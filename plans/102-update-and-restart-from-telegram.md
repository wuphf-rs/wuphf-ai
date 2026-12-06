# Plan 102: `/update` and `/restart` from Telegram (every process re-execs itself)

> **Executor instructions**: as plan 058. Build limits: one build at a time,
> `CARGO_BUILD_JOBS=2 nice -n 19`, `-p` the crates touched, `GOMAXPROCS=2`
> for Go. Never on battery. Stage explicit paths only.

## Status

- **Priority**: P1 — the owner asked for it (2026-12-06)
- **Effort**: L
- **Depends on**: plan 064 (`wuphf-update`), plan 084 (panel data pages)
- **Planned at**: `5685a49`, 2026-12-06
- **Status**: DONE (live test pending the owner)
- **Category**: feature / ops

## Why

The scheduled check (plan 064) tells the owner a release is out, but
installing it means SSH, `sudo wuphf-server update`, and restarting by
hand. The owner wants to do both from the bot's private chat: `/update`
installs the newest release and restarts everything; `/restart` restarts
without updating.

## Owner decisions (2026-12-06)

| # | Decision |
|---|---|
| 1 | Typed in the bot's private chat (where the release notice lands). The connector only forwards; the core checks the owner and decides. |
| 2 | `/update` previews the plan (versions, release page) with a ✅ button; `/update!` installs without the preview, as `/status!`. |
| 3 | `/restart` restarts every part; `/restart <part>` only the matching ones (`/restart telegram`). No preview. |
| 4 | **Restart by `execve`, not systemd.** Each process replaces itself with the binary at its own path, so no root, no polkit, no unit changes beyond where the binaries live, and it works the same under systemd, Docker, tmux and by hand. |
| 5 | **The environment, argv and the rest are carried over exactly**: the process image is snapshotted at the very start of `main` and the exec uses that snapshot, not whatever the process holds by then. |

## Design

### The process image (`wuphf-process` crate, `connectors/shared/process`)

Captured first thing in `main`, before any config or env file is read:

| Part | Captured | Carried by |
|---|---|---|
| Executable | `current_exe()` / `os.Executable()` at start (before any update renames over it) | the exec path. Never `/proc/self/exe` at exec time: after an update it names the deleted old file. |
| argv | `args_os()` / `os.Args`, **argv[0] included** | Rust `CommandExt::arg0` + args; Go `syscall.Exec(path, argv, env)` |
| Environment | `vars_os()` / `os.Environ()` | Rust `env_clear().envs(snapshot)`; Go the `env` argument. Nothing in wuphf calls `set_var`/`Setenv` today, but a later library that does would otherwise leak into the next image. |
| Working directory | `current_dir()` / `os.Getwd()` | restored before the exec |
| Standard streams | inherited | stdin/stdout/stderr (the journal's socket, the tmux pane) stay |
| Every other descriptor | closed | all fds ≥ 3 are marked close-on-exec just before the exec (`/proc/self/fd`). Rust and Go open everything `O_CLOEXEC` already; this catches a C library that did not. A leaked descriptor holding a `flock` (the session lock, the update lock) would make the new image refuse to start. |
| Signal mask / dispositions | reset | Rust's `exec` empties the mask and restores `SIGPIPE`; execve resets handlers. Go: `syscall.Exec` does the same via the runtime. |
| PID | kept | systemd (`Type=simple`), Docker (tini) and the shell see the same process. |

A failed exec returns its error and the process keeps running: the owner
is told why.

### Lifecycle stream (one channel to every process)

Connectors, providers and plugins reach the core three different ways
(plugins have no stream at all), so restarts get one service of their own:

```proto
service LifecycleTransport {
  rpc Attend(AttendRequest) returns (stream LifecycleSignal);
}
message AttendRequest {
  string binary = 1;   // "wuphf-telegram"
  string version = 2;  // its --version
  string part = 3;     // connector / provider / plugin id ("telegram-main")
}
message LifecycleSignal { oneof body { Restart restart = 1; } }
message Restart {}
```

Any token the core accepts from that kind of client (connector, provider,
observer) authenticates it. Every binary attends at start and re-attends
with backoff while the core is away. On `Restart` it re-execs. The core's
`Lifecycle` hub knows who is attached and at what version, so the restart
page can list them, and the post-restart report checks the versions.

### Order of a restart or update

1. `/update` only: `Updater::apply` with no `Services` (no systemctl). It
   writes the binaries into `install_dir`; a failure stops here and is
   reported.
2. The core writes `restart.json` in the update state dir: why, when, and
   what it expects back (each attached part → the version it should report).
3. Every targeted attended part gets `Restart`.
4. When the core is a target (`/restart`, `/update`), it re-execs itself
   last, a second after signalling, so the signals are flushed.
5. The new core reads `restart.json`, waits up to 60 s for the expected
   parts to attend, then tells the owner through the notice targets:
   `✅ Restarted: 6 parts on 0.6.0` or `⚠️ wuphf-misc did not come back (last
   seen 0.5.1)`. Then it deletes the file.

A part that does not speak lifecycle yet (anything 0.5.x, i.e. the first
update to this release) is listed as "restart it yourself".

### Panel pages and the commands

botconf gains a hook `DataSource::command(viewer, args)`: when the panel
command's first word is none of its own (`list`, `set`, …), the host's
data source may take it and answer with a page to open or a message. The
core takes:

| Typed | Panel args | Does |
|---|---|---|
| `/update` | `update` | opens the `update` page: installed vs newest per binary, the release page, ⬆️ Install (Confirm) |
| `/update!` | `update!` | installs at once, answers "⬆️ Updating to X…" |
| `/restart` | `restart` | restarts every part, answers "🔄 Restarting…" |
| `/restart telegram` | `restart telegram` | restarts the parts whose id or binary contains `telegram` |

The `update` and `restart` pages are also reachable from the Health page,
so the panel's own command (and the TUI) reaches them. The Telegram
connector maps `/update` and `/restart` (private chats only) to its panel
with those args, and lists them in `/help` and the private command menu.
Owner checks are the panel's: someone not in `owner_ids` gets nothing.

### Where binaries can be updated

`/update` needs `install_dir` writable by the core's user:

- **systemd (deploy/systemd)**: binaries move to `/var/lib/wuphf/bin`
  (owned by `wuphf`), every unit's `ExecStart` points there, and the core's
  unit gets `ReadWritePaths=/var/lib/wuphf/bin /var/lib/wuphf/update`. The
  README gets the one-time migration. Trade-off (accepted): a compromised
  core can now replace binaries; the signed `SHA256SUMS` still guard what
  is downloaded.
- **NixOS module, Docker image**: the binaries are read-only (store, image).
  The `update` page says the host updates through Nix / a new image;
  `/restart` works as everywhere.
- **Dev**: `install_dir` set to a test folder (see the update wiki page).

## Steps

1. **botconf**: `DataSource::command` (default: none) and its use in
   `Panel::command_text`; tests; release `v0.20.0`; bump wuphf.
2. **Process image**: `crates/wuphf-process` (`Image::capture`,
   `Image::exec`) and `connectors/shared/process` (same API). Tests: a
   helper child that execs itself and reports argv (argv[0] included), env
   (an env var set *after* the snapshot must not survive), cwd, and that a
   non-CLOEXEC descriptor did not leak.
3. **Lifecycle**: `lifecycle.proto`, the core's hub + service (auth by any
   client token), `Lifecycle` clients in `wuphf-process` and
   `connectors/shared/process` (attend, re-attend, exec on `Restart`).
4. **Every binary attends**: `wuphf-server` snapshots its image; the Go
   binaries (telegram, whatsapp, instagram, x, misc, mediaconv) and
   whatsapp-rust snapshot and attend.
5. **Orchestration**: restart/update in the core (`restart.json`, signal
   order, self-exec, the post-restart report).
6. **Panel**: the `update` and `restart` pages and the command hook; the
   read-only install-dir message.
7. **Telegram**: `/update`, `/restart` in private chats → panel args; help
   and menu.
8. **Docs and deploy**: systemd units + README migration, Docker/NixOS
   notes, `config/example.toml`, the wiki's update page.

## Verification

- Unit: image capture/exec (helper child, Rust and Go), hub
  attach/detach/signal, `restart.json` round trip and the report text,
  page contents (update available, current, read-only), command hook
  parsing (`update!`, `restart telegram`).
- botconf: an unknown verb reaches the data source; its own verbs do not.
- Live (dev): a test install dir with v0.5.0, `/update` in the bot's
  private chat, every pane re-execs with the same args and env, the
  report arrives.

## Out of scope

- Updating parts on other hosts (`remote = true`): they are restarted,
  not updated, and the report names them as still on the old version.
- `nixos-rebuild` from Telegram.
- Rolling back from Telegram (`wuphf-server update --rollback` stays).

## Execution notes (2026-12-06)

Built as planned, in `2a93871`..`5da2582` (botconf `v0.20.0`, `70cef9d`).

- **Where the commands are taken.** `/update` and `/restart` are taken in a
  *bot's* private chats: the bot session's own, and the panel helper bot's.
  A user-account session's private chats are with people, who may type
  `/update`, so there they are left alone (`/<panel> update` still works
  anywhere the panel does).
- **"Back" means a later seat.** Each attendance gets a seat number;
  a part counts as back when it attends from a seat at or after the one the
  restart recorded. Comparing attach times flaked when a part attached in
  the same millisecond as the request. `restart.json` leaves seats out: in
  the core that reads it every attendance is new.
- **Panel.** `DataPages` moved to `data_pages.rs` as sections owning their
  routes; the control section adds ⬆️ Updates and 🔄 Restart to the Health
  root and takes the panel subcommands. Only owners reach any of it (the
  settings service checks every act's actor against `owner_ids`).
- **Release notice** now offers `/update` before the shell command.
- **Exec check.** The descriptor test fails when close-on-exec marking is
  disabled (verified for Rust and Go), so a leaked `flock` would be caught.
- **Not verified live.** No binary was run against a real core here
  (dev bins not rebuilt, per the owner). Live test: a dev core with
  `[updates] install_dir` set to a folder holding v0.5.0 binaries;
  `/restart` first (every pane keeps its args and env, same PID), then
  `/update`. Parts on 0.5.x do not attend; the first update to 0.6 needs one
  manual restart.
