# Migrating from watgbridge

`wuphf-server migrate-watgbridge` moves a watgbridge setup to wuphf without
opening new topics. It imports two things into a fresh wuphf database:

- **Every topic** becomes a wuphf conversation that keeps its topic. wuphf
  posts into the topics you already have and sends no info card.
- **Every message pair** watgbridge remembered (a WhatsApp message and its
  Telegram copy) becomes a wuphf message. Replies, edits, deletes and
  reactions on messages bridged before the switch keep crossing over.

watgbridge's `calls` topic becomes wuphf's
[`📞 Calls` topic](Configuration.md), and its Status topic becomes wuphf's
`📢 Status` topic. Each is renamed the first time it is used.

It reads every database watgbridge supports: SQLite (the default), Postgres
and MySQL. It needs the topic-based schema watgbridge has used since January
2023.

## Steps

1. **Stop watgbridge.** Keep its config and its databases.
2. **Set wuphf up** ([Getting started](Getting-Started.md)), with:
   - **the same Telegram bot token** watgbridge used. A bot can only edit
     and delete its own messages, so another bot could not edit or delete
     the copies watgbridge sent. The bot stays an admin of the group, with
     "manage topics";
   - a WhatsApp connector (`whatsapp-rust` or `whatsapp-main`);
   - a `many-to-one` rule from that connector into watgbridge's group:

     ```toml
     [rules.whatsapp-mirror]
     kind = "many-to-one"
     source_connector = "whatsapp-rust"
     destination = "telegram-main:telegram:channel:1234567890"
     ```

     watgbridge's `target_chat_id` `-1001234567890` is
     `telegram:channel:1234567890` here: drop the `-100`.

   Don't start the core yet. If you already have, the import still works
   as long as nothing has been bridged.
3. **Look first:**

   ```sh
   wuphf-server migrate-watgbridge \
     --config config.local.toml \
     --watgbridge-config /path/to/watgbridge/config.yaml \
     --dry-run
   ```

   It prints what it would import and what it skips, and why.
4. **Import**, with the same command without `--dry-run`. It backs the wuphf
   database up first (`<database>.before-watgbridge`) and says so. If it
   stops partway, put that file back and run it again.
5. **Start wuphf and link WhatsApp again.** watgbridge's WhatsApp login is
   not reused, so scan the QR code or enter the pair code.
6. Optionally, send `/resync all` in the group to rename every topic into
   wuphf's titles now, instead of as each chat next speaks.

## Options

| Option | What it does |
|---|---|
| `--watgbridge-config <path>` | watgbridge's `config.yaml`. Its `database`, `whatsapp.login_database` and `telegram.target_chat_id` say where everything is. A relative SQLite path is relative to the config's folder. |
| `--db <url>` | watgbridge's database as a URL instead: `sqlite://gobot.sqlite.db`, `postgres://user:password@host:5432/gobot`, `mysql://user:password@host:3306/gobot`. |
| `--wa-store <url>` | watgbridge's WhatsApp login database (whatsmeow's store) as a URL. |
| `--rule <id>` | The rule to import into, when several mirror WhatsApp into that group. |
| `--dry-run` | Report only. |

## Direct chats

watgbridge names direct chats by phone number. WhatsApp now names people by
a hidden id (a LID), and wuphf follows it. The importer looks each number up
in watgbridge's WhatsApp login database and imports the chat under its LID,
with the phone number kept as another name for it. A chat whose LID is
unknown stays under its number. The connector moves it to the LID when it
learns it, and the chat keeps its topic. Without the login database (it
cannot be read, or `--wa-store` names none), every direct chat starts under
its number.

## What does not carry over

- **The text and media of old messages.** watgbridge never stored them. A
  reply to an old message still quotes it, but other devices may show the
  quote without a preview.
- Receipts, read marks and watgbridge's per-message settings.
- Old call notes and stories. The Calls and Status topics themselves carry
  over.
- watgbridge's own settings: configure wuphf's in its config or panel.
