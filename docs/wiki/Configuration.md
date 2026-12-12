`supports_disappearing_timers` (matching the core); `supports_sticker_packs` (matching the core; needs mediaconv's `media.sticker_pack`); `[sticker_metadata]` (pack name, author, link). |# Configuration

Every part reads one TOML file, and the secrets come from environment
variables. This page explains how that fits together, then every section of
the core's config and what each connector needs. Every option is also
described in its part's example file (`config/example.toml`,
`connectors/*/config.example.toml`, …). Those examples are generated from the
code, so they are always complete and current.

## How configuration works

- **One file per part.** The core reads `--config` (on a server,
  `/etc/wuphf/core.toml`); each connector, provider and wuphf-misc reads its
  own. In the dev tree each part uses `config.local.toml` (ignored by git)
  when there is one, and the checked-in example otherwise.
- **Secrets live in the environment, never in the file.** An option ending in
  `_env` (`token_env`, `core_token_env`, `observer_token_env`, …) holds the
  *name* of an environment variable, and the part reads the value from it.
  In development they are all in one `.env.local` at the repository root; on
  a server, each part has its own `/etc/wuphf/<part>.env`, which systemd
  loads.
- **Environment overrides.** Any core key can also be set by the environment:
  `WUPHF_CORE_` plus the key path in upper case, `__` between levels
  (`WUPHF_CORE_LISTEN`, `WUPHF_CORE_FUNCTIONS__MAX_DEADLINE_MS`). The
  connectors read `WUPHF_LOG_LEVEL`, and Telegram its credentials (below).
- **The setup screens.** `<binary> setup` edits a part's file and the env
  file, with every option's description. `g` generates a token, chats are
  picked by name, and a save is checked the way the part checks it at
  startup. This is the easiest way to write a config.

## Tokens: how the parts trust each other

Every part that connects to the core presents a token, and both sides read it
from a variable **of the same name**. Generate each one once (`g` in setup,
or `openssl rand -hex 32`) and give both sides the same value.

| Who connects | Core side | Its own side |
|--------------|-----------|--------------|
| A connector | `[[connectors]] token_env` | `core_token_env` |
| A function provider (mediaconv, Instagram's `[functions]`) | `[[functions.providers]] token_env` | `token_env` |
| Callers of functions, when the core asks for one | `[functions] invoke_token_env` | `functions_token_env` (connectors), `invoke_token_env` (misc) |
| The TUI, Neovim (`wuphf-nvim`), wuphf-misc, `settings reload`/`export`/`import` | `observer_token` | `--token`, `observer_token_env`, `WUPHF_OBSERVER_TOKEN` |

The core refuses to start while a listed connector's variable is unset, and
it accepts a connector only with its own token. A second session for a
connector that is already connected is refused.

## The core's config

### Basics

```toml
listen = "127.0.0.1:50051"            # where every gRPC service listens
database_url = "sqlite://wuphf.sqlite" # messages, media, settings; relative to the working directory
# max_media_bytes = 33554432           # largest file accepted (32 MiB)
# orphan_media_retention_seconds = 86400
# observer_token = "…"                 # required unless listen is local-only
notify = ["telegram-main:telegram:user:704338780"]  # where notices go
```

Keep `listen` on `127.0.0.1` unless connectors run on other hosts. In that
case put it behind TLS or a VPN, and set `observer_token`.

Besides trouble, the `notify` chats are told each time the core starts
("🟢 wuphf core 0.3.0 started") and each time a connector or function provider
connects ("🔌 telegram-main connected"), reconnects included. Turn that off
with:

```toml
[notices]
startups = false
```

They also get wuphf's own news, each item once:

- **Release notes**: after an update, "📝 What's new in wuphf 0.5.0" for
  every version since the one the core last ran. The notes are built into
  `wuphf-server`, so this works the same for Docker, Nix and
  `wuphf-server update`. A fresh install gets none.
- **Developer notices**: "📣 From wuphf's developer" for urgent news between
  releases, such as a platform change that needs an update. The core reads
  them every 6 hours from wuphf's repository and sends only notices signed
  with wuphf's release key. It sends nothing else and reports nothing back.

```toml
[notices]
release_notes = false   # skip release notes (for good, not saved for later)
developer = false       # don't read or relay developer notices
# feed_url = "https://…/notices.toml"  # a fork's feed (its key: [updates.wuphf] public_key)
```

Some chats take nothing from the bridge (plan 083). The connectors report
them: WhatsApp Status (anything posted there would be a story to every
contact), channels you don't own or admin, and admin-only groups where
you're not an admin. Mark more with `receive_only = true` in a
[`[chats]` block](#chatsname-per-chat-settings). A message or an edit typed
in such a chat's topic gets 👎 and a note that deletes itself after 30
seconds; reactions still go (a reaction to a story reaches its poster as an
emoji in their DM). By default, deleting your message's mirror copy deletes
the message on the source too; `keep_mirror_deletes = true` in a `[chats]`
block keeps it there.

Your own stories (plan 084): reply `/status` to a message in a WhatsApp
Status topic, or write `/status <text>`. The settings panel opens on a
preview (who sees it, as your phone's status privacy says) with ✅ Post and
✖️ Cancel; `/status!` posts at once. `/wuphf` in the Status topic offers
"📢 Write a post" too. Any owner can post, from any Telegram account in
`owner_ids`: when the bridge runs on another account, the preview comes
from the panel's helper bot. Once posted, your message gets 👍; a post that
fails gets 👎 and a "Not posted:" reply with the reason. Both WhatsApp
connectors post stories. The Rust one sends a story to the people your
status privacy names: all saved contacts, all but a deny list, an allow
list, or the selected custom lists. It reads that privacy as your phone
synced it, or, when the phone never did (you kept the default), from
WhatsApp's server. It posts nothing when it is "close friends".

```toml
[stories]
mirror = true          # mirror stories at all
expire_copies = false  # delete mirror copies 24 h after a story was posted
```

To skip one person's stories, set `stories = false` in a `[chats]` block
naming their direct chat.

Calls (plan 094): an incoming WhatsApp call posts a note in a `📞 Calls`
topic ("📞 Bob is calling", 📹 for video, "in [G] Family" for a group
call), edited once the call settles: missed, answered on another device, or
declined on another device. The caller's name links to their topic when
there is one. The topic belongs to the `calls` chat of each WhatsApp
connector, which a `many-to-one` rule mirrors like any chat; leave it out
with `except_chats = ["whatsapp-main:calls"]`. It takes nothing from you.
The Status topic is named `📢 Status`.

Channels (plan 085): every followed channel mirrors into its own topic,
which takes nothing from you. A channel you own or admin takes posts like
Status does: `/post` or `/post!` in its topic (or "📢 Write a post" in
`/wuphf`), and editing your message there edits the post. Each mirrored
post shows its reaction counts as a footer line (`❤️ 120 · 👍 34`), read
every few minutes and edited in only when they change. Only `whatsapp-main`
posts to channels and reads the counts.

```toml
[channels]
counts_poll_minutes = 15  # how often the counts are read; 0 = never
counts_max_age_days = 30  # posts older than this keep their last counts
```

Communities (plan 085): a group in a WhatsApp community is titled
`[G] Community › Group`, and its info card names the community. Name the
community (its own id, offered by the setup's chat picker) in a rule's
`only_chats` or `except_chats`, or in a `[chats]` block, and it covers
every group in it, including ones added later.

Broadcast lists (plan 085): a broadcast someone sent you shows in their
DM's topic, tagged `[broadcast]` after their name. Your own broadcast from
the phone shows in the DM topic of each person it went to. Nothing is ever
sent to a broadcast list.

### `[[connectors]]`: who may connect

One entry per connector you run:

```toml
[[connectors]]
id = "telegram-main"                  # = the connector's connector_id
platform = "telegram"                 # whatsapp, telegram, instagram, … or other:<name>
token_env = "WUPHF_CONNECTOR_TELEGRAM_MAIN_TOKEN"
supports_threads = true               # Telegram only: it can post into topics
supports_topic_create = true          # … and create them
# supports_disappearing_timers = true # WhatsApp: must match the connector's own setting
# supports_sticker_packs = true       # WhatsApp: send a Telegram /pack as packs; must match too
owner_ids = ["704338780"]             # your account on this platform
```

`owner_ids` is the only way to allow settings changes from a chat, and it can
only be changed in the file.

### `[rules.<id>]`: what mirrors where

```toml
# Every WhatsApp chat into its own topic of one forum group.
[rules.wa-to-telegram]
kind = "many-to-one"
source_connector = "whatsapp-main"
destination = "telegram-main:telegram:channel:2060340733"
# only_chats = ["whatsapp-main:120363012345678901@g.us"]   # an allowlist, or …
# except_chats = ["whatsapp-main:15551234567@s.whatsapp.net"]  # … a blocklist

# One chat into one chat (or one topic): an exception to the rule above.
[rules.family]
kind = "one-to-one"
priority = -1                          # lower wins when rules overlap
source = "whatsapp-main:120363098765432109@g.us"
destination = "telegram-main:telegram:channel:2060340733#7"
```

- A `many-to-one` destination must be on a connector with
  `supports_threads` and `supports_topic_create`.
- When several rules match a chat, the lowest `priority` (default 0) wins,
  then the lowest id.
- The id is the rule's identity: renaming it starts new topics.
- Chats may be written in any address form the platform uses (see
  [Concepts](Concepts.md#one-chat-many-addresses)).

### `[chat_state]`: pin, mute and archive

```toml
[chat_state]
pin = "both"        # off, to_mirror, to_source or both
mute = "both"       # Telegram side needs a user session
archive = "both"    # archive = closed topic on Telegram
```

Directions are named from the source chat: `to_mirror` means WhatsApp →
Telegram only. A `[chats]` block changes them for one chat.

### `[chats.<name>]`: per-chat settings

```toml
[chats.family]                  # any name without "."
chat = "whatsapp-main:120363011111111111@g.us"   # or its topic, or a community
mute = "off"                    # pin, mute, archive: as in [chat_state]
receive_only = true             # nothing typed in the mirror is sent there

[chats.aunt]
chat = "whatsapp-main:15550001111@s.whatsapp.net"
stories = false                 # don't mirror her stories

[chats.whatsapp]
connector = "whatsapp-main"     # every chat of the connector
keep_mirror_deletes = true      # deleting a mirror copy keeps the source message
bio_updates = "mirror"          # off, topics (default) or mirror: see below
picture_updates = "topics"

[chats.photos]
chat = "whatsapp-main:120363022222222222@g.us"
files = ["image", "video"]      # send them as documents: no recompression
keep_media = true               # never purge this chat's media (see Media retention)

[chats.neighbours]
chat = "whatsapp-main:120363033333333333@g.us"
skip = ["sticker", "animated_sticker"]   # text image video gif audio file sticker animated_sticker
senders_except = ["whatsapp-main:15550009999@s.whatsapp.net"]  # or senders_only = [...]
reactions = "to_mirror"         # edits, deletes, reactions, receipts: off, to_mirror, to_source, both
mark_read = ["on_send"]         # and "button": see below
typing = true                   # "typing…" before what you send from the mirror
# typing_min_ms = 1000          # each send types for a random time in between
# typing_max_ms = 3000          # (at most 10000)
# active_minutes = 5            # stay online this long after you send
show_typing = true              # their "typing…" in the topic while you are active

[chats.memes]
chat = "whatsapp-main:120363044444444444@g.us"
media_max_age_days = 7          # this chat's media goes after a week (0 = no age limit)

[chats.telegram]
connector = "telegram-main"
max_message_length = 0          # never turn long text into a file there
edit_mode = "repost"            # in_place or repost
delete_mode = "tombstone"       # revoke or tombstone
```

- `skip`, `senders_only` and `senders_except` leave messages from the
  source chat out: they are dropped, not stored, so changing the setting
  later brings none back. A message is skipped when every part of it is a
  skipped kind (a photo with a caption is a photo). Your own messages are
  never left out by sender, and nothing you write in the mirror is skipped.
- `bio_updates` and `picture_updates` say where a WhatsApp contact's new
  bio ("💬 Bio: …") and a chat's new picture ("🖼️ Photo changed", with the
  photo) are posted: `off`, nowhere; `topics` (the default), in the chat's
  topic when it has one; `mirror`, also in a new topic for a chat your rules
  mirror but that has none yet (it opens with the chat's info card and the
  change). A chat no rule mirrors never gets a topic. With `mirror` on a
  whole connector, every mirrored contact who changes their bio or photo
  gets a topic. WhatsApp also sends empty bio updates (an expiring About
  running out, or a bio hidden from you): they are ignored.
- A contact's number change is posted in their topic ("📱 Changed their
  number from +old to +new"); the chat moves to the new number and keeps
  its topic, and the old number still reaches it.
- `edits`, `deletes`, `reactions` and `receipts` (the 👍 / 👀 on copies)
  cross as their direction says; a held one is still recorded where it
  happened. A reaction by lone-emoji reply counts as a reaction.
- `mark_read = ["on_send"]` marks the WhatsApp chat read as you send into
  it from the mirror (as your phone does when you reply). With read
  receipts off in WhatsApp, only your phone sees it read: the senders get
  no blue ticks. The connector remembers the incoming messages it has not
  marked since it started.
- `mark_read = ["button"]` puts a "✓ Mark read" button on the newest
  incoming copy in the chat's topic; when a newer copy arrives the button
  moves to it. Tapping it marks the WhatsApp chat read. A bot session
  attaches the button itself. A user session sends that copy through its
  panel helper bot (`panel_bot_token`), as it does labelled stickers, so the
  copy shows "via @yourhelperbot", takes a moment longer, and its media is
  uploaded twice. For the old copy's button to come off, turn on inline
  feedback for the helper bot once: @BotFather → `/setinlinefeedback` →
  the bot → Enabled. Albums and a user session's stickers carry no button.
- `typing = true`: before a message you send from the mirror goes out, the
  WhatsApp chat shows you typing (recording, for a voice message) for a
  random 1–3 s (`typing_min_ms` / `typing_max_ms`, at most 10 s). A burst
  types once. Typing needs the connector online, so it stays online for
  `active_minutes` (5) after your latest such send, then goes offline
  again. While it is online WhatsApp holds back your phone's
  notifications, and contacts see you online if your privacy allows it.
  Sends into that chat wait behind the typing.
- `show_typing = true`: while the connector is online after you send into
  the chat from the mirror (`active_minutes`), the contact's or members'
  "typing…" (or "recording…") shows in its mirror topic, and stops when
  they stop. WhatsApp tells the bridge only while it is online, so other
  chats' typing never shows. It works without `typing`. Members
  `senders_except` leaves out (or `senders_only` does not name) show none.
- `files` (`image`, `video`, `gif`, `audio`), `max_message_length`,
  `edit_mode` and `delete_mode` change how copies look, over the target
  connector's `[rendering]`. They are read from the side a copy goes to: a
  block on a chat covers its copies in the mirror and what you send into
  it; a connector's block covers only that connector's copies. An album
  that cannot mix files and photos goes as files when any of it would.
  `files = []` sends none as files, even with `attachments_as_files` on.
  Only Telegram has edit and delete modes; Instagram has no rendering
  options.

- A block names a `chat` or a `connector`, never both. A chat may be the
  source chat, its mirror topic (with `#thread`), or a WhatsApp community,
  which covers its groups. Either form of a WhatsApp contact (phone or LID)
  works once the connector has seen both, like a rule's chats.
- A setting left out takes the next block down. The order, most specific
  first: the source chat's block, its topic's, its community's, the source
  connector's, the mirror connector's, then the global value.
- Two blocks naming the same chat may not set the same setting: the change
  is refused. If they meet only through two forms of one contact (one by
  phone, one by LID), neither applies for that setting, and you get one
  notice.
- Everything here can be set from `/wuphf` → Chat settings, with pickers for
  the chat and the connector.
- `receive_only`, `mirror_deletes_kept`, `stories.muted` and
  `chat_state.chats` were moved here; a file that still has them is refused
  with where each went, and stored overrides of them are moved for you.

### `[topics]`: topic names and icons

Connectors report a chat's name as parts. The core names each mirror topic by
filling in the template for the chat's kind. The defaults give the names
wuphf has always used:

```toml
[topics.names]
direct = "[P] {{ name }}"
group = "[G] {% if community %}{{ community }} › {% endif %}{{ name }}"
channel = "[C] {{ name }}"
community = "[G] {{ name }}"
status = "📢 Status"
calls = "📞 Calls"

[topics.icons]                  # none by default
# group = "👥"
# direct = "👤"
```

Templates are [minijinja](https://docs.rs/minijinja) (Jinja). The variables:

| Variable | What it holds |
|---|---|
| `name` | The chat's display name. For a person: the saved name, else `Business (Business)`, else `Push name (number)`, else the number. For anything else: its title. |
| `saved`, `push`, `business`, `number`, `username` | A person's saved name, the name they set, their business name, their phone number and their handle. |
| `community` | The community a WhatsApp group belongs to. |
| `platform`, `connector`, `kind` | The source chat's platform (`whatsapp`), connector id and kind. |

For example:

```toml
[topics.names]
direct = "👤 {{ name }}"
group = '{% if platform == "instagram" %}📸 {% endif %}{{ name }}'
```

A part the connector doesn't know is empty, so `{% if number %}…{% endif %}`
works. An unknown variable or a syntax error is refused when you save. If a
template renders blank, the default for its kind is used instead. Telegram
cuts names at 128 characters, ending them with "…".

An icon is one emoji. Telegram accepts only the emoji of its own topic-icon
set; the Telegram connector reports that set, and the panel offers it. An
icon outside the set is refused.

A `[chats]` block can name its own chats' topics. `topic_name` and
`topic_icon` cascade like every `[chats]` setting (the chat's block first,
see above), and `[topics]` comes last:

```toml
[chats.family]
chat = "whatsapp-main:120363011111111111@g.us"
topic_name = "👪 {{ name }}"
topic_icon = ""                 # empty: no icon, whatever [topics.icons] says
```

When a template or icon changes, only the topics whose name changes are
renamed, one every 3 seconds. Before saving such a change, the panel and
`wuphf-server settings set` show how many topics it renames, with a few of
them, and ask you to confirm (`settings set --yes` skips the question).
`/resync` in a topic asks the source for the chat's current name, then
renames the topic.

### `[media_retention]`: how long media is kept

The core keeps a copy of every photo, video, voice note, sticker and file it
bridges. Once each copy of a message is delivered, the core's copy is only an
archive. These settings decide when it goes:

```toml
[media_retention]
max_age_days = 0      # media older than this is purged; 0 = any age (default)
max_total_mb = 5120   # over this many MiB in all, the oldest go first; 0 = no cap
```

- A purge removes only the bytes. Messages, replies, edits, deletes and
  reactions keep working. Re-sending (retrying a failed send, or `/status`
  on a message whose media is gone) can't carry the file.
- Never purged: media still on its way to a chat, media held while a rule is
  paused by the health checks, and chat pictures.
- Per chat: `media_max_age_days` replaces the global age (0 = any age; the
  size cap still applies), and `keep_media = true` keeps the chat's media
  through both age and size.
- A sweep runs every 15 minutes, starting when the core starts. It also
  deletes uploads that no message uses, once they are older than
  `orphan_media_retention_seconds`.
- The total counts only stored media, not the database file. Freed space
  goes back to the OS. The first start after upgrading converts the database
  once (a full `VACUUM`). That needs free disk space the size of the database
  and holds up the start while it runs.
- Upgrading with more than 5 GiB of media purges the oldest on the first
  sweep. To keep everything, set `max_total_mb = 0` before upgrading.

### `[functions]`: providers

```toml
[functions]
# invoke_token_env = "WUPHF_INVOKE_TOKEN"   # set it to require a token from callers

[[functions.providers]]
id = "mediaconv"
token_env = "WUPHF_PROVIDER_MEDIACONV_TOKEN"
functions = ["media.convert", "media.still_video", "media.sticker_pack"]

[[functions.providers]]           # only for wuphf-misc's Instagram downloader
id = "instagram-main"
token_env = "WUPHF_PROVIDER_INSTAGRAM_TOKEN"
functions = ["instagram.fetch_media"]
```

List only providers you run. A listed provider that is down makes every
animated sticker wait up to the connector's `media_convert_timeout_ms` before
falling back. Deadlines, queue sizes and keepalives have defaults; see the
example file.

### `[updates]`: updates and the release check

```toml
[updates]
# check_interval_seconds = 86400   # how often serve checks; 0 = never
# install_dir = "/var/lib/wuphf/bin"   # default: beside wuphf-server; /update needs it writable
# state_dir = "/var/lib/wuphf/update"
# prerelease = false

[updates.wuphf]                    # wuphf's own binaries
# enabled = true
# from = "release"                 # or "source": build the tag on this host

[[updates.sources]]                # a binary you build yourself
name = "my-misc"
repository = "https://codeberg.org/you/wuphf-misc"   # GitHub, Gitea/Forgejo or GitLab
binaries = ["wuphf-misc"]
# forge = "gitea"                  # needed for hosts other than github.com, gitlab.com, codeberg.org
# asset = "{binary}-{os}-{arch}"   # {binary} {tag} {version} {os} {arch} {goarch}; .tar.gz works
# public_key = "RW…"               # its minisign key (else SHA256SUMS only)
# from = "source"
# build = "make OUT=$OUT"          # puts the binaries in $OUT
# services = { "wuphf-misc" = "wuphf-misc.service" }
```

See [Operations → Updates](Operations.md#updates).

## Each connector

Every connector config starts with the same four keys:

```toml
core_address = "127.0.0.1:50051"
connector_id = "whatsapp-main"                          # = the core's [[connectors]] id
core_token_env = "WUPHF_CONNECTOR_WHATSAPP_MAIN_TOKEN"  # = the core's token_env
log_level = "info"
```

| Connector | What else it needs |
|-----------|--------------------|
| Telegram | `session_file`; `supports_threads`/`supports_topic_create` on. Credentials from the environment: `WUPHF_TELEGRAM_APP_ID`, `WUPHF_TELEGRAM_APP_HASH`, and `WUPHF_TELEGRAM_PHONE` (+ `_PASSWORD` for 2FA) for a user session, or `WUPHF_TELEGRAM_BOT_TOKEN` for a bot. `panel_bot_token` and `[panel]` for a user session's settings panel. |
| WhatsApp (Go or Rust) | `session_database`; `client_mode` (`android` or `android_business`, fixed at pairing); `login_method` (`qr` or `pair_code` with `phone_number`); `supports_disappearing_timers` (matching the core); `[sticker_metadata]` (pack name, author, link). |
| Instagram | `cookies_file` (exported browser cookies: at least `sessionid`, `csrftoken`, `ds_user_id`, `mid`, `ig_did`), `session_file`, `state_file`; `[functions]` to serve wuphf-misc. |

Shared by the connectors:

- `[rendering]`: how copies look on that platform. `attachments_as_files`,
  `max_message_length` (longer text becomes a file), and on Telegram
  `edit_mode` (`in_place` or `repost`) and `delete_mode` (`revoke` or
  `tombstone`). A core `[chats]` block can change each of them for one chat
  or for the connector.
- `media_convert_timeout_ms` and `functions_token_env` for sticker
  conversion.

The keys marked **Runtime** in a connector's example file can be changed while
it runs (below).

## mediaconv and wuphf-misc

```toml
# providers/mediaconv
core_address = "127.0.0.1:50051"
provider_id = "mediaconv"                    # = the core's [[functions.providers]] id
token_env = "WUPHF_PROVIDER_MEDIACONV_TOKEN"

# misc
core_address = "127.0.0.1:50051"
observer_token_env = "WUPHF_OBSERVER_TOKEN"  # the core's observer_token
[instagram]
enabled = true
chats = ["whatsapp-main:120363012345678901@g.us"]
# max_per_minute, max_concurrent, dedup_hours, reply_on_failure, caption
```

## Runtime settings

These change while everything runs, without a restart:

- the core's `rules`, `notify`, `chats`, `chat_state`, `topics`, `stories`,
  `channels`, `media_retention` and `notices`;
- each connector's runtime keys (`log_level`, `[rendering]`,
  `[sticker_metadata]`, `media_convert_timeout_ms`), under
  `connector_settings.<connector id>`;
- wuphf-misc's `log_level` and every `[instagram]` option (turn the
  downloader on, pick its chats by name), under `plugin_settings.misc`.

A change is checked like the file and stored in the database as an override.
`unset` returns to the file's value. Ways to change them:

- **In Telegram:** send `/wuphf` for a panel of buttons (the account must be
  in the connector's `owner_ids`). `/wuphf help` lists text commands such as
  `/wuphf set notify ["telegram-main:telegram:user:123"]`.
- **From a terminal:** `wuphf-server settings --config FILE list`, then `get`,
  `set`, `unset`, `add`, `remove`. This edits the database directly, and also
  works while the core is down. Afterwards, `settings reload` (with
  `WUPHF_OBSERVER_TOKEN`) tells a running core to pick the change up.

A change that would rename mirror topics (a `[topics]` template or icon, or a
chat's `topic_name` / `topic_icon`) is shown before it is saved: how many
topics it renames, and a few of them. The panel asks with 💾 Save / ✖️
Cancel; `settings set` asks y/N, unless you pass `--yes`.

Everything else (`listen`, `database_url`, the connectors, tokens,
`[functions]`, `[updates]`) is read at startup: change the file and restart.

## Common setups

- **WhatsApp + Instagram into one Telegram forum group:** two `many-to-one`
  rules, one per source connector, with the same `destination`. Each chat
  gets its own topic.
- **Only a few chats:** `only_chats` on the rule.
- **One chat elsewhere:** a `one-to-one` rule with `priority = -1` next to the
  catch-all.
- **Two WhatsApp accounts:** two connectors with different ids, tokens and
  session files, and a rule each.
- **A whole Telegram sticker set to WhatsApp:** in the topic that mirrors the
  WhatsApp chat, reply `/pack` to any sticker of the set. The chat gets it as
  installable packs (60 stickers each, "Title (1/2)"…), which the recipient
  adds with a tap. Needs `supports_sticker_packs` on the WhatsApp connector
  and in its `[[connectors]]` entry (NixOS: `stickerPacks = true`), and
  wuphf-mediaconv serving `media.sticker_pack`. A target without packs gets
  the set's link instead.
- **A topic's name is wrong** (a rename failed, or someone renamed it by
  hand): type `/resync` in it. It goes back to the name wuphf has for the
  chat, and the command is deleted; when the name was already right it
  answers "✅ Already named …", and when wuphf has no name for the chat yet
  it says so. WhatsApp channel names are refreshed each time a WhatsApp
  connector connects (a channel rename sends no event). `/resync all` in any topic does every
  topic of that forum, one every 3 seconds so your messages are not held up
  (300 topics take 15 minutes; a restart drops the rest, send it again). It
  uses the name wuphf already has: a name only the WhatsApp connector has
  learned since arrives with the chat's next message or contact sync.
