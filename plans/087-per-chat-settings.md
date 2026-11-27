# Plan 087: Per-chat settings, event options, and human-like presence

> **Executor instructions**: as plan 080. Build limits: one build at a time,
> `CARGO_BUILD_JOBS=2`, `nice`; whatsapp-rust with `CARGO_BUILD_JOBS=1` and
> the memory watchdog; never build on battery
> (`/sys/class/power_supply/AC/online` = 0). No local `nix build` of packages:
> the pre-commit hook checks the vendor hashes, and CI builds. Work on branch
> `chat-state-override-aliases`; one commit per phase at least.

## Status

- **Priority**: P1
- **Effort**: XL (four phases, each M–L)
- **Depends on**: the branch's first commit (`chat_state` overrides match
  any known address form: `KnownChat`, `resolve::known_chat`); plan 088
  (pickers offer every chat) before phase 1
- **Category**: settings / core / protocol / connectors (Telegram, both
  WhatsApp, Instagram)

## Why

Almost every option that changes how an event is mirrored is global or
per connector: rendering lives in each connector's config, `receive_only`
and `stories.muted` are flat lists, `mirror_deletes_kept` is per connector,
and only `chat_state` has per-chat overrides. The owner wants:

- per-chat overrides for most settings, in one place;
- more event options: skip by kind, sender filters, follow-up toggles,
  media sent as files so platforms do not recompress it;
- the bridge to behave like a person on WhatsApp: "typing…" before a send,
  marking a chat read, and the contact's typing shown in the mirror topic.

## Design decisions (asked of the owner, 2026-11-26)

| # | Decision |
|---|---|
| 1 | **One `[chats.<name>]` block** holds every per-chat setting. The name is free (no `.`). |
| 2 | **A block names a `chat`, a `connector` or a `community`** (exactly one). The most specific wins, field by field: chat > community > connector > global. A `chat` may be the source chat or its mirror topic, in any known address form (the branch's first commit). |
| 3 | **Same specificity, same field, two blocks: a config error** naming both blocks (a live edit is refused the same way). Fields set in only one block merge. |
| 4 | **A clash found only at runtime** (two blocks name the phone JID and the LID of one chat): one owner notice naming both blocks, and neither block's value applies for that field (the next level down does) until fixed. |
| 5 | **Rendering is decided by the core and sent as hints** on each dispatch. A connector's own `[rendering]` stays its default when a dispatch carries no hint. Connectors stay thin (AGENTS.md). |
| 6 | **Fold in** `chat_state.chats`, `receive_only`, `stories.muted` and `mirror_deletes_kept`. Rule `only_chats`/`except_chats` stay in rules (routing). |
| 7 | **Old keys are an error** that names the new key; stored settings move by SQL data migration (no serde aliases; memory "migrations over serde aliases"). |
| 8 | **New event options**: skip by message kind, sender allow/block in groups, per-direction toggles for edits / deletes / reactions / receipts, media as file per media kind. |
| 9 | **App privacy settings are read by the connector** and reported to the core; the core never asks for what the app would not do. Per-chat config can only be stricter. |
| 10 | **Typing before a send**: the bridge shows "typing…" (text), "recording…" (voice) or "uploading…"-style presence for a random time in a fixed range, then sends. Range per chat, default 1–3 s. |
| 11 | **Mark read**: automatically when the owner sends in the chat from the mirror (everything before it), and a "mark read" button on new mirrored messages. Only when the app's read receipts are on. |
| 12 | **Their typing → the topic**: a WhatsApp contact or member typing shows "typing…" in the mirror topic, only for topics the owner sent to through the mirror in the last N minutes (WhatsApp reports typing only for subscribed chats). |
| 13 | **Everything is configurable from the Telegram panel** (`/wuphf`): adding, editing and removing a `[chats]` block, its selector (chat / community / connector pickers offering every chat the connector sees, plan 088) and every field of every phase. A field added by a later phase is in the panel in that same phase. |

Planner decisions (no owner input needed; change them in review if wrong):

| # | Decision |
|---|---|
| P1 | The core picks the random typing duration and sends it as `typing_ms` on the create dispatch; the connector only executes it. Keeps the decision testable in the core with a seeded RNG. |
| P2 | Typing time holds the chat's ordered queue (the connectors deliver in order). Messages queued behind one wait; a burst of messages gets typing only on the first, then sends the rest without a delay. |
| P3 | Skip kinds are the ones the model knows today: `text`, `image`, `video`, `gif` (video + animated), `audio`, `file`, `sticker`, `animated_sticker`. `voice`, `view_once`, `poll` need connector flags: added in phase 3 only if the connectors already see them, else listed as follow-ups. |
| P4 | A skipped message is not stored (like a muted story), so changing the setting later brings back nothing. Documented. |
| P5 | `community` blocks use the community the connector last reported for the source chat (plan 085, `ChatProfile.community`). |

## Shape

```toml
[chats.whatsapp]                 # connector-wide defaults
connector = "whatsapp-main"
files = ["image", "video"]       # send as documents: no recompression
typing_before_send = { min_ms = 1000, max_ms = 3000 }
mark_read = ["on_send", "button"]

[chats.family]
chat = "whatsapp-main:120363…@g.us"   # or its mirror topic, any address form
pin = "off"                            # chat_state, as before
receive_only = true
skip = ["sticker"]
senders = { except = ["whatsapp-main:1555…@s.whatsapp.net"] }
edits = "to_mirror"                    # off | to_mirror | to_source | both
reactions = "both"
show_typing = true

[chats.aunt]
chat = "whatsapp-main:1555…@s.whatsapp.net"
stories = false                        # was stories.muted
```

The global defaults stay where they are (`[chat_state]`, `[stories]`) or
come from the connector's `[rendering]`; `[chats]` only overrides.

## Phases

### Phase 1: the `[chats]` framework (M–L)

1. `wuphf-settings`: `ChatsConfig = BTreeMap<String, ChatSettingsEntry>`
   with the selector (`chat` | `connector` | `community`, exactly one) and
   every field optional. Static checks: one selector, known connector,
   decision 3 clashes. Old keys (`chat_state.chats`, `receive_only`,
   `stories.muted`, `mirror_deletes_kept`) fail with a message naming the
   new key.
2. Migration (next free number; 088 takes one first): move stored runtime overrides of the old keys into
   `chats.<name>` entries (generated names: `chat-1`, … or the old override
   name). Add a `migration_tests` case.
3. `wuphf-core`: a `ChatSettings` resolver on `RoutingConfig` that takes a
   conversation's `KnownChat`s plus its community and returns the merged
   settings with where each field came from. `chat_state_policy`,
   `marked_receive_only`, story mutes and `keeps_mirror_deletes` read it.
   Runtime clash → owner notice once per (blocks, field) and a fallback
   (decision 4).
4. botconf: `chats` as a `per_entry` runtime map; panel form with the
   selector (the chat and connector pickers; a community is picked as a chat,
   see the 087 phase 1 notes) and every
   field (decision 13). Each later phase adds its fields to this form and a
   panel test for them. Regenerate `config/example.toml`.
5. Tests: specificity order, merge, static clash error, runtime clash
   notice and fallback, migration, each folded setting still works.
6. Docs: Configuration (one `[chats]` section replaces four), Concepts,
   architecture.

### Phase 2: rendering hints (M)

1. Protocol: `Rendering { repeated AttachmentKind files; optional uint32
   max_message_length; optional EditMode edit_mode; optional DeleteMode
   delete_mode }` on create, edit and delete dispatches.
2. Core fills it from the resolved settings of the target chat.
3. Connectors (Telegram, both WhatsApp, Instagram): a hint overrides the
   connector's `[rendering]` default. `files` sends those kinds as
   documents (Telegram `sendDocument`, WhatsApp `DocumentMessage`).
4. Tests per connector with the fake senders; core test that the hint
   follows the most specific block.

### Phase 3: event options (M–L)

1. `skip = [kinds]`: dropped in the core before storing (P4), source →
   mirror only; the owner's own sends from the mirror are never skipped.
2. `senders = { only = [...] }` or `{ except = [...] }`: group members by
   any address form (`KnownChat` on the member id).
3. `edits`, `deletes`, `reactions`, `receipts`: a `ChatStateDirection`
   each, checked in `route_edit` / `route_delete` / reaction and receipt
   routing. Default `both` keeps today's behaviour.
4. Voice / view-once / poll flags: only if the connectors already report
   them; otherwise listed under follow-ups.
5. Tests for each option in the core; docs.

### Phase 4: presence (L)

1. **Privacy report**: both WhatsApp connectors read the account's privacy
   settings (read receipts, last seen / online) at start and on change, and
   send a new `AccountPrivacy` event; the core keeps it per connector.
2. **Typing before a send**: `typing_before_send = { min_ms, max_ms }`; the
   core sets `typing_ms` and a `presence` kind (composing / recording) on
   the create dispatch (P1, P2). WhatsApp connectors send chat presence,
   wait, send, then `paused`.
3. **Mark read**: `mark_read = ["on_send", "button"]`. A new
   `MarkChatReadDispatch { chat, up_to_platform_message_ids, senders }`
   from the core: on the owner's send through the mirror (everything
   before it) and on a button tap. Skipped when the reported privacy has
   read receipts off. Telegram: an inline "Mark read" button on new copies,
   removed when tapped (see open question 1).
4. **Their typing → the topic**: `show_typing = true` and
   `typing_window_minutes` (default 10). WhatsApp connectors subscribe to
   presence for chats the core names (the owner sent there through the
   mirror within the window) and report a new `ChatPresenceEvent`; the core
   sends a `TypingDispatch` to the mirror topic; Telegram sends the chat
   action into the topic (bot `sendChatAction` with `message_thread_id`,
   user `messages.setTyping` with `top_msg_id`). Repeated every ~5 s while
   typing lasts (Telegram's action expires).
5. Tests: core (privacy gates, window, random range with a seeded RNG),
   connectors with fakes; docs; live test list for the owner.

### Phase 4 decisions (asked of the owner, 2026-11-27)

| # | Decision |
|---|---|
| 14 | **The "Mark read" button rides on the helper bot's inline results**, as labelled stickers do (`sticker_inline.go`): a user session sends the copy as the helper's inline result, which carries the bot's button. A bot session attaches it directly. |
| 15 | **Only the newest incoming copy per topic carries it**; when a newer one arrives, the previous copy's button is removed (the helper edits it by its inline message id, which needs inline feedback on: @BotFather → `/setinlinefeedback`). Tapping marks the chat read up to that message and removes the button. |
| 16 | **Media copies carry it too**: the helper uploads the media for its inline result, as it does stickers (twice the upload). An inline send past its budget falls back to the plain send without a button. |
| 17 | **An active window instead of always offline**: the WhatsApp connectors stay offline (so the phone gets its notifications) until the owner sends into a chat through the mirror; then the connector is online for `active_minutes` (default 5, per chat in `[chats]`), and offline again. Typing before a send, and their typing in the topic, work inside the window. The owner shows as online there only as their WhatsApp privacy allows. |

Phase 4 lands in three commits: **4a** privacy report, active window and
typing before a send; **4b** mark read (on send, and the button); **4c**
their typing in the topic.

## Open questions

1. ~~Buttons under a Telegram user session~~: decisions 14–16.
2. **Does hiding "online" on WhatsApp also hide typing?** Not verified;
   decision 9 does not gate typing until a live test says otherwise.

## Follow-ups (not in this plan)

- `receive_only`'s exact-address matching is fixed by phase 1 (it moves
  onto the resolver).
- Voice / view-once / poll kinds if phase 3 step 4 finds they need
  connector work.
- Online presence and real-time typing from the mirror to the source
  (the owner chose not to, 2026-11-26).
