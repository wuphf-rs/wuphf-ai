# Release notes

One file per release, named for its version: `0.5.0.md`. Each is built into
`wuphf-server` and sent to the owner's notice chats on the first start at
that version (plan 097). A core that skipped versions gets every note since
the one it last ran. `scripts/release.sh X.Y.Z` refuses to tag without
`X.Y.Z.md`.

Write for the person running wuphf, not for developers:

- Plain text. Telegram shows Markdown markers (`**`, `#`) as they are.
- What changed for them, what to do (a new setting, a step after updating),
  and what to watch out for. Leave out refactors and internals.
- Short: a few bullets. A long note arrives as a file.
