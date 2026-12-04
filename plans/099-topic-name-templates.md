# Plan 099: Topic names and icons from templates the core renders

> **Executor instructions**: as plan 080. Read the whole plan before starting;
> honour the STOP conditions. Plan 098 (sender labels) may be in flight on
> `main`: rebase onto it, and do not touch `sender_name`, `PersonName` /
> `format_person_name` as sender names, or 098's label code.

## Status

- **Priority**: P2
- **Effort**: L
- **Depends on**: 091 (resync queue, done), 088 (known chats, done), a
  botconf-panel preview step (step 1 below)
- **Planned at**: `6482792`, 2026-12-04
- **Category**: proto, core, settings, all three source connectors, Telegram

## Why

The owner wants to choose how mirror topics are named. Today nobody can:
each source connector bakes the name into one opaque string, and the core
relays it unchanged (`Conversation.title` → `ProvisionThread.title` /
`MessageRetitleDispatch.title`).

- whatsmeow: `names.go` (`tagged`, `formatPersonName`), `community.go`
  (`groupTitle`), `status.go` (`statusTitle`).
- whatsapp-rust: `names.rs` (`tagged`, `format_person_name`,
  `STATUS_TITLE`), `community.rs`, `chats.rs`.
- Instagram: `threads.go` (`ChatTitle`).
- core: `CALLS_TITLE` (`wuphf-model/src/call.rs`).

The `[P]`/`[G]`/`[C]` tags and the `Name (number)` and `Community › Group`
forms are bridge decisions that sit in connectors, which AGENTS.md says
should stay thin. This plan moves them into the core as templates.

## Owner decisions (grilling, 2026-12-04)

| # | Decision |
|---|---|
| 1 | **The core renders, from parts.** Connectors send a chat's name as structured parts (`ChatName`) instead of a tagged string. |
| 2 | **One template per chat kind, plus a `[chats]` override.** `topic_name` / `topic_icon` in `[chats]` blocks override per chat, community or connector, through the existing cascade. A template without placeholders pins a fixed name. |
| 3 | **A template change renames every affected topic, paced** (plan 091's queue and pace). |
| 4 | **The defaults reproduce today's names byte for byte.** Upgrading renames nothing. |
| 5 | **Variables**: person parts, group parts, and source info. No live stats (member count, mute or pin state). |
| 6 | **The Status and Calls topics are templated too.** |
| 7 | **Templates are runtime keys**, editable in the panel and validated on save. |
| 8 | **Topic icons are in scope**: one emoji per kind and per `[chats]` block. No colours. |
| 9 | **The syntax is minijinja** (Jinja), with strict undefined variables. |
| 10 | **An icon is a plain emoji.** The Telegram connector maps it to Telegram's default topic-icon set. The default is no icon. |
| 11 | **Backfill**: a new `DescribeChats` request asks source connectors for the parts of chats already mirrored, paced. |
| 12 | **The rendered name is used everywhere a chat is named**: pickers, `/status`, call notes, the info card. |
| 13 | **Sender names are out of scope** (plan 098's territory). |
| 14 | **One name per conversation**, not one per destination. |
| 15 | **The Telegram connector declares its usable icons.** The core refuses any other icon on save, and the panel offers the declared ones as a picker. |
| 16 | **`/resync` asks the source first**: it fetches fresh parts through `DescribeChats`, then re-renders. `/resync all` paces those requests too. |
| 17 | **For a person, `{{ name }}` is today's display form**: the saved name, else `Biz (Business)`, else `Push (number)`, else the number. |
| 18 | **The panel previews before saving**: the new template rendered for up to 3 real chats of that kind, plus how many topics will be renamed. |
| 19 | The planner defaults below were confirmed as a whole. |

Planner decisions (confirmed by the owner, except where marked):

| # | Decision |
|---|---|
| P1 | **Kinds**: `direct`, `group`, `channel`, `community`, `status`, `calls`. Instagram DMs and groups map to `direct` and `group`. *Changed while writing:* `broadcast` was dropped because a broadcast list has no topic (its messages go to each person's DM, plan 085; whatsapp-rust `broadcast_title`). `community` was added because proto `ChatKind` already has it (a community's own chat, today `[G] Name`). |
| P2 | **Config**: `[topics.names]` and `[topics.icons]`, both keyed by kind. `[chats]` gains `topic_name` and `topic_icon`. Precedence: chat → community → connector → kind default. |
| P3 | **Variables**: `name`, `saved`, `push`, `business`, `number`, `username`, `community`, `platform`, `connector`, `kind`. A group's or channel's own name is `name` (no separate `group` variable). A missing part is an empty string, so `{% if number %}` works. Strict mode rejects only unknown variable names. |
| P4 | **Proto**: `ChatName` replaces `MessageCreateEvent.chat_title`, `ChatUpdate.title` and `ListedChat.title`/`kind`. Core and connectors ship together in one release. |
| P5 | **Storage**: `Conversation.title` holds the *rendered* name, and the new `Conversation.icon` holds the rendered icon. Parts live in `ChatProfile.name` and `ListedChat.name`. All of these are JSON payloads, so **no migration** is needed. A stored tagged title stays as the fallback until parts arrive, which is safe because it already equals the default render. |
| P6 | **Reconcile**: at startup and on every settings change, re-render each conversation that has mirror threads, compare with its stored title and icon, and queue only the differences. |
| P7 | **Limits**: the core truncates to the destination's declared `max_thread_title` with `…`. A render that comes out blank falls back to the kind's default template, then to the chat id. |
| P8 | `ProvisionThread` and `MessageRetitleDispatch` carry an optional icon. Telegram sets `icon_emoji_id`; the topic colour is untouched. |
| P9 | **(new)** A Premium account declares the same default topic-icon set, because a plain emoji has no custom-emoji document outside it. |

## Design

### 1. botconf: a preview step (prerequisite)

botconf-panel has no step that shows text before a Set; the TUI's
`Confirm` covers only quit, delete and regenerate. Add an optional host
**preview hook** per key: `preview(key, new_value) -> Option<String>`. When
it returns text, the panel's edit flow shows it with **Save / Cancel**
before calling Set. `wuphf settings set` prints the same text and asks
y/N, unless `--yes`. Write it as a botconf plan, implement it, and tag the
release; Claude may push botconf `main` and its tags. Then bump wuphf's
botconf tag.

**STOP** if this grows past a day: ship 099 without the preview, record
that in the README row, and plan the preview separately.

### 2. Proto (`client.proto`, `server.proto`, `common.proto`)

```proto
// A chat's name as parts (plan 099). The core renders the topic name.
message ChatName {
  ChatKind kind = 1;
  // The chat's own name: a group's subject, a channel's name, an Instagram
  // thread's title. Empty for a WhatsApp direct chat.
  string title = 2;
  // A direct chat's person. Empty when unknown.
  string saved = 3;     // address-book name
  string push = 4;      // the name they set themselves
  string business = 5;  // business name
  // Digits; when no phone number is known, the id WhatsApp shows instead
  // (an unmapped LID), exactly what today's brackets show.
  string number = 6;
  string username = 7;  // an Instagram handle
  // The community's plain name, also in ChatCommunity.title. Carried here
  // so the first message names its topic right.
  string community = 8;
}
```

- `ChatKind` gains `CHAT_KIND_STATUS = 5`. Calls are core-owned and need no
  wire kind.
- `MessageCreateEvent`: `chat_title` (3) is reserved and replaced by
  `ChatName chat_name = 17`. `ChatUpdate`: `title` (3) is reserved and
  replaced by `ChatName name = 16`. `ListedChat`: `title` (2) and `kind` (3)
  are reserved and replaced by `ChatName name = 4`. A change of `ChatName`
  renames the topic, and is never a note, as `title` is today.
- `Capabilities`:
  - `uint32 max_thread_title = 5`, in UTF-16 code units (Telegram: 128).
  - `repeated string topic_icons = 6`: the emoji this account may use as
    thread icons.
- `ProvisionThread` and `MessageRetitleDispatch` gain `optional string
  icon`. On a retitle, absent leaves the icon as it is and empty removes it.
- `DescribeChats { request_id, repeated chat_ids }` (server → connector) is
  answered by `ChatNames { request_id, repeated ChatNameEntry { chat_id,
  ChatName name } }`. It copies `ProbeChats`/`ProbeResult`: not a dispatch,
  never stored, and the answer is due within 20 s (a late answer counts as
  none). A chat the connector cannot describe is left out.

### 3. Connectors stop tagging

- **whatsmeow**:
  - `chatNamer.resolve` returns a `ChatName`: direct (parts from the
    contact store and LID mapping, as `PersonName` resolves them today),
    group (`title` plus `community`), channel, community, and status.
  - Delete `tagged`, `statusTitle` and `groupTitle`'s tagging.
  - `formatPersonName` stays as it is for sender names (plan 098).
  - Answer `DescribeChats` through the same namer.
- **whatsapp-rust**: the same changes in `names.rs`, `community.rs` and
  `chats.rs`. `format_person_name` stays for sender names.
- **Instagram**: `ThreadDirectory.ChatTitle` becomes `ChatName { kind,
  title, username when known }`. It answers `DescribeChats` with one thread
  fetch per chat.
- **Telegram**:
  - `chatlist.go` sends `ChatName { kind, title }`.
  - It declares `max_thread_title = 128` and `topic_icons`: the `alt` emoji
    of `messages.getStickerSet(inputStickerSetEmojiDefaultTopicIcons)`,
    fetched before registering and cached as an emoji → document id map.
  - `CreateForumTopic` sets `IconEmojiID` when the dispatch carries an icon.
  - `RetitleThread` sends `EditForumTopic` with `Title` and `IconEmojiID`
    (0 removes the icon). `TOPIC_NOT_MODIFIED` stays a success.
  - It answers no `DescribeChats`, because Telegram chats are never named by
    a template here.

### 4. Core: rendering (`wuphf-core/src/topic_name.rs`, new)

- **`TopicTemplates`** is built in `RoutingConfig` from `[topics]` and the
  `[chats]` overrides. It holds a `minijinja::Environment` with
  `UndefinedBehavior::Strict` and one compiled template and icon per kind.
  `RoutingConfig::validate` does three checks:
  - it compiles every template;
  - it renders each one against a sample context for its kind (an unknown
    variable fails with `topics.names.direct: unknown variable 'nmae'`);
  - it checks that each icon is a single emoji.

  This runs through `schema.rs` derive, so botconf refuses a bad value with
  that reason.
- **Icon membership**: an icon must appear in the `topic_icons` of some
  registered thread-capable connector. The runtime keeps the declared sets
  in a shared, live set filled at registration, and derive checks it. An
  icon saved while no such connector is registered is accepted and checked
  again at registration (logged, and noticed to the `notify` chats).
- **`render(kind, parts, chat_settings, connector) -> (String, Option<String>)`**:
  - **Template**: the `[chats]` `topic_name`/`topic_icon` cascade, then
    the kind's default.
  - **Context**:
    - `name` is the person display (`saved`, else `business (Business)`,
      else `push (number)`, else `number`) when any person part is set,
      otherwise `title`.
    - `platform` and `connector` come from the source connector, and
      `kind` is the kind's config word.
  - **Output**: trimmed and truncated (P7). Defaults:

    | kind | name | icon |
    |---|---|---|
    | direct | `[P] {{ name }}` | none |
    | group | `[G] {% if community %}{{ community }} › {% endif %}{{ name }}` | none |
    | channel | `[C] {{ name }}` | none |
    | community | `[G] {{ name }}` | none |
    | status | `📢 Status` | none |
    | calls | `📞 Calls` | none |

- **`Core::chat_display_name(&ChatRef)`** is the one place a chat's name
  comes from:
  - the conversation's stored rendered title when the chat is mirrored;
  - else a render from `ChatProfile.name` or `ListedChat.name`;
  - else the legacy `ChatProfile.title`;
  - else the chat id.

  Every reader of `Conversation.title`, `ChatProfile.title` or the known
  chats' `title` switches to it: the `wuphf.chat` name lookup in pickers,
  `/status`, call notes (`calls.rs`, "called in …"), the info card, and
  `posts.rs` / `profile_updates.rs`. Grep for `.title` on those types.

### 5. Core: when names are rendered and applied

- **Ingest and ChatUpdate**:
  - Store the parts in the source profile (`ChatProfile.name`).
  - `maybe_retitle` / `retitle_conversation` compare the *rendered* name and
    icon with the conversation's stored ones instead of the raw title.
  - Provisioning renders too (`provision_title` and its icon).
- **The resync queue (plan 091) holds conversations, not endpoints**:
  `ResyncEntry { conversation, force }`. A pop does four things:
  1. re-renders the conversation;
  2. skips it when nothing changed and `force` is off;
  3. otherwise stores the new title and icon on the conversation;
  4. saves a durable `RenameThread` dispatch for **every** mirror thread
     of the conversation.

  The conversation is written only at pop time, so after a restart the
  entries not yet popped still differ and are queued again. The queue
  needs no persistence.
- **`/resync all`** queues the conversations of the forum's thread
  endpoints with `force`.
- **Reconcile** (`Core::reconcile_topic_names`) runs at startup and after
  every settings swap. It queues (without `force`) each conversation with a
  mirror thread whose render differs from its stored title or icon. A
  `[chats]` change therefore touches only the chats it covers.
- **Backfill**:
  - **Who**: every conversation whose source profile has no `name`.
  - **How**: one `DescribeChats` per chat, one every `RESYNC_EVERY` (3 s),
    on the same pacer as renames.
  - **After**: the answers update profiles, which queue renames when the
    render changed.
  - No flag is needed, because "has no parts" describes the state itself.
    A chat that is never described is asked again at the next startup, one
    request each, which is cheap.
- **`/resync`**:
  1. sends `DescribeChats` for that chat;
  2. on the answer, or at the 20 s timeout, queues the conversation with
     `force`;
  3. deletes the command, as today.

  `/resync all` asks the forum's chats one by one at the pace and queues
  each one with `force` once it is answered.

### 6. Settings (`wuphf-settings/src/config.rs`, `chat_settings.rs`)

- `TopicsConfig { names: TopicNames, icons: TopicIcons }`, where both types
  are structs with one `Option<String>` per kind, `#[botconf(runtime)]`, and
  titles such as "Direct chat topic name". Empty means the default.
- `chat_settings!` gains `topic_name: String` and `topic_icon: String`. An
  empty `topic_icon` means explicitly no icon.
- botconf preview hook: render the new value for up to 3 chats of that kind
  (the most recently active conversations), and count the conversations
  reconcile would queue.

## Tests

- **topic_name**:
  - The defaults reproduce today's strings for a table of parts (saved,
    business, push with number, LID-only, community group, channel,
    community, status, calls, and an Instagram DM and group).
  - Unknown variables and syntax errors are refused with the key name.
  - Truncation happens at a character boundary with `…`, and a blank render
    falls back.
  - The `[chats]` cascade works at chat, community, connector and kind
    level.
- **core**:
  - Changing a kind's template queues only the conversations whose render
    changed, and a pop dispatches one rename per mirror thread.
  - A restart before the pop re-queues (no persistence).
  - An unchanged render without `force` dispatches nothing.
  - `/resync` sends `DescribeChats`, then a forced rename, and also renames
    after the timeout.
  - Backfill asks only for chats without parts, paced.
  - The icon is carried on provisioning and on retitle.
  - `chat_display_name` follows its fallback order.
- **settings**: an icon outside the declared sets is refused, and an icon
  saved with no connector registered is accepted.
- **connectors**:
  - Each one's `ChatName` matches the parts behind today's titles (rewrite
    the `[P]`/`[G]` assertions in `chats.rs`, `community.rs`, `posting.rs`
    and the Go tests to parts).
  - Each answers `DescribeChats`.
  - Telegram maps emoji to a document id, sets the icon on create and edit,
    and clears it with 0.
- **Upgrade**: a database from `6482792` with tagged titles renames nothing
  at startup under the default templates. Only the backfill's requests go
  out.

## Docs

- Wiki Configuration: `[topics]`, the `[chats]` `topic_name`/`topic_icon`
  keys, the variables, the defaults and examples (`👤 {{ name }}`,
  `{% if platform == "instagram" %}📸 {% endif %}{{ name }}`).
- Wiki Concepts (titles).
- `plans/README.md`.
- Release notes: templates and icons are new, and default names are
  unchanged.

## Not now

- Sender-name templates (after 098).
- Topic colours: Telegram sets them only at creation.
- Different names per destination.
- Renaming a source chat from its topic.
- Reading the forum's topics to skip renames that are already right
  (plan 091's "not now").

## Execution notes (2026-12-05)

Done as designed, except:

- **A migration after all.** `0031_known_chats_named.sql` empties
  `known_chats`: the chats listed before held a tagged title and no parts.
  Connectors list them again, with parts, when they connect. Conversations
  and profiles needed none (P5). It is 0031 because plan 098, made on main
  at the same time, takes 0030.
- **botconf** (step 1) is botconf plan 020:
  - `v0.19.0`: `Panel::preview` and `Action::Confirm`;
  - `v0.19.1`: `SettingsStore::candidate`, the snapshot `set` would publish,
    so the preview compares routing before and after a change.
  - Both wuphf workspaces pin `v0.19.1`.
- **The preview** (decision 18):
  - It is `Core::topic_renames(candidate routing)`, the same comparison
    reconcile queues, so its count is exact. It works for any key that can
    rename topics (`topics.*`, `chats.*`).
  - A change that renames no topic is stored without a preview.
  - It lists the first three renames by current name, not the most
    recently active chats: conversations record no activity time.
  - `wuphf-server settings set` shows it and asks y/N; `--yes` skips that.
- **Registration**: `max_thread_title` and `topic_icons` describe the
  account, so they are kept out of the registration-equals-config check
  (`ThreadFacts`, recorded in one shared `ThreadFactsBook`).
- **Telegram as a source** now gets the default tags (`[G] Family`, not
  `Family`). This shows only if a Telegram chat is mirrored into forum
  topics.
- **The observer TUI** shows a chat's display name (`{{ name }}`), not the
  templated topic name.
- `RENAME_EVERY` (3 s) names the pacer's interval for the core, the CLI and
  the preview.
- Release notes: `release/notes/0.6.0.md`. The proto change means the core
  and connectors ship together, hence a minor version.
