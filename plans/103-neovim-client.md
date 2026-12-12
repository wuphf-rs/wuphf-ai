# Plan 103: a Neovim chat client (`wuphf-nvim` sidecar + `clients/nvim`)

> **Executor instructions**: as plan 058. Build limits: one build at a time,
> `CARGO_BUILD_JOBS=2 nice -n 19`, `-p` the crates touched. Never on battery.
> No release builds, no `install-dev-bins.sh`, no local nix package builds.
> Stage explicit paths only. Commit each step on `main`; do not push wuphf.
> `Propheci/nvim-ui` may be pushed (main + tags), never force-pushed.

## Status

- **Priority**: P2 — the owner asked for it (2026-12-12)
- **Effort**: L
- **Depends on**: plan 018 (observation log + observer service)
- **Planned at**: `63ed4e5`, 2026-12-12
- **Status**: DONE (live test pending the owner)
- **Category**: feature / client

## Why

`wuphf-tui` lets the owner read and answer every bridged chat from a
terminal. The owner lives in Neovim and wants the same there: chat list,
history, live follow, compose and reply, attachments both ways and
notifications, as normal buffers so motions, search and yank work.

## Owner decisions (2026-12-12)

| # | Area | Decision |
|---|---|---|
| 1 | What | A chat client over `ObserverTransport` (a second observer client, like `wuphf-tui`). No bridge logic in the client. |
| 2 | Where | In this repo: `clients/nvim/` (Lua) and a `wuphf-nvim` crate. |
| 3 | Reach | The owner runs the SSH tunnel (`LocalForward`/autossh). The plugin takes `server` and `token = { env = ... }` or `{ cmd = {...} }`; the token reaches the sidecar by env and is never logged or written. |
| 4 | Transport | A Rust sidecar `wuphf-nvim` started with `jobstart(cmd, { rpc = true })`: msgpack-RPC on stdio. Requests for list/get/send/media; notifications for live messages, connection state and progress. |
| 5 | Split | Thin sidecar (typed proxy, media file I/O, reconnect). Lua owns all view state. `ObserverClient` moves from `wuphf-tui` into a shared crate `wuphf-observer-client`. |
| 6 | Handshake | First call `hello` → `{ protocol, version }`. Lua refuses a different `protocol` with one error naming both versions. `protocol` bumps only on breaking RPC changes. |
| 7 | Sidecar binary | Built with the core (nix package next to `wuphf-tui`, release artifacts). The plugin runs `wuphf-nvim` from PATH, `opts.cmd` overrides; when missing, `:Wuphf build` / lazy `build` runs `cargo build --release -p wuphf-nvim` and uses `target/release`. |
| 8 | Lifetime | The sidecar runs while the `:Wuphf` tab is open; closing the tab stops it. |
| 9 | Media auth | `MediaTransport` also accepts the observer token. No token set → observer clients have no media (clear error in Neovim). |
| 10 | UI library | `Propheci/nvim-ui` (owner's shared buffer-UI layer). Gains MIT + semver tags; `v0.2.0` adds what chat needs (step 0). wuphf pins `version = "^0.2"`. |
| 11 | Layout | `:Wuphf` opens a tabpage: chat list (left), history (right), compose (under history only). |
| 12 | History render | Component DSL per message; live messages appended and older pages prepended without re-rendering the rest. Full re-render on `<C-l>`, `:Wuphf redraw`, and on resize. |
| 13 | Wrap | `wrap` + `linebreak` + `breakindent` with `breakindentopt=shift:N` so continuation lines align under the message text. |
| 14 | Rendering | `HH:MM sender: text`; edited → dim `(edited)` virt text; deleted → strikethrough + `(deleted)`, text kept when known; reply → a `↪ sender: snippet` virt line above; attachments → `[📎 name (size)]` lines. Follow mode in the winbar (`f`). |
| 15 | Compose | Scratch buffer, multi-line. `<CR>` (normal) or `<C-s>` (insert) sends and clears. `r` on a message sets the reply target (shown in the compose winbar, `<Esc>`/`x` clears). |
| 16 | Send echo | An optimistic dim line with an inline spinner ("sending…"), replaced when the live stream echoes it (`sent_by = "wuphf-nvim"`; matched by platform id, else chat + text within 30 s); marked failed with the error. |
| 17 | Attachments in | `o` on an attachment downloads to `stdpath("cache")/wuphf/media/<media_id><ext>` (reused) and `vim.ui.open`s it; `s` saves to a prompted path. Spinner while downloading. |
| 18 | Attachments out | `:Wuphf attach {file}` (file completion) and `a` in compose (`vim.ui.input`, file completion). Pending files in the compose winbar, removable; uploaded on send with byte progress, then `SendMessage { media_ids }`. Text optional. |
| 19 | Notifications | `vim.notify` for incoming messages in chats other than the open one. Desktop notifications opt-in: `notify.desktop = false | true | function(msg)`; `true` runs `notify-send`, only while Neovim is unfocused (`FocusLost`). Mutes (`m` in the list, `:Wuphf mute`) apply to both and persist in `stdpath("state")/wuphf.json`. |
| 20 | Unread | Client-local counts of live incoming messages per chat since the tab opened; reset on opening the chat; muted chats dimmed. Not persisted. |
| 21 | Reconnect | The sidecar retries with backoff and re-subscribes, notifying `connection {state}` (shown in the winbar with a spinner). On reconnect Lua re-lists chats and refetches the open chat's newest page, deduping by `(connector_id, chat_id, platform_message_id)`. |
| 22 | Commands | One `:Wuphf [open <chat> | attach <file> | mute [chat] | reconnect | redraw | build]`, context-aware completion; a bare `:Wuphf` opens the tab. `:Wuphf open` without an argument uses `vim.ui.select` (so telescope/snacks/fzf-lua pickers apply). |
| 23 | Conventions | Neovim ≥ 0.10. Inert until `setup()` (defaults apply without it). Buffer-local `nowait` keys only, a hint line per view. Highlight groups `Wuphf*` linked with `default = true`. Buffers `wuphf://chats`, `wuphf://chat/<connector>/<chat>`, `wuphf://compose/<connector>/<chat>`; filetypes `wuphf-chats`, `wuphf-chat`, `wuphf-compose`. Sends carry `client = "wuphf-nvim"`. |
| 24 | Tests | Rust: media auth, the shared client, the sidecar's RPC against an in-process observer. Lua: pure modules (render, state, echo matching, unread) headless under a pinned Neovim 0.10 in CI. nvim-ui: smoke tests for each addition. |
| 25 | Plan shape | One plan, steps below, one commit each. |

## Design

### RPC between Lua and `wuphf-nvim` (protocol 1)

msgpack-RPC on stdio (Neovim's `rpcrequest`/`rpcnotify` from the Lua side;
the sidecar answers requests and sends notifications). Field names are
snake_case maps; timestamps are integer milliseconds.

| Kind | Method | Params | Result |
|---|---|---|---|
| request | `hello` | `{}` | `{ protocol = 1, version }` |
| request | `list_chats` | `{}` | `[ chat ]` (most recent first) |
| request | `get_messages` | `{ connector_id, chat_id, before_ms?, limit }` | `[ message ]` (newest first) |
| request | `send` | `{ connector_id, chat_id, thread_id?, text, reply_to?, files = [path], client_ref }` | `{ platform_message_id }` (may be empty) |
| request | `download` | `{ media_id, path }` | `{ path, bytes }` |
| notify (sidecar→Lua) | `message` | `message` | — |
| notify | `connection` | `{ state = "connecting" \| "connected" \| "disconnected", error? }` | — |
| notify | `progress` | `{ client_ref, done, total }` | — (uploads and downloads) |

The sidecar subscribes to all chats once connected; Lua filters. Uploads
stream the file from disk through `MediaTransport.UploadMedia` (the sidecar
never holds a whole file), then call `SendMessage`.

The sidecar is started with the server URL in argv and the token in
`WUPHF_OBSERVER_TOKEN`; it logs to stderr only (Lua shows stderr lines in
`:messages` at debug level), never stdout (the RPC channel).

### nvim-ui v0.2.0 additions (step 0)

| Addition | Why |
|---|---|
| `Buffer:append_components(children, follow)` / `Buffer:prepend_components(children)` — render a subtree, splice its lines, apply its highlights and decorations, extend (append) or shift (prepend) the line index. `prepend` keeps the view on the same content. | Live messages and older pages without a full re-render; the cursor still finds tagged items on new lines. |
| Node options `virt_text = { {text, hl}, ... }` (+ `virt_text_pos`) and `virt_lines_above = { { {text, hl} } }`, emitted as extmarks. | `(edited)`, reply quote lines. |
| `kind` placement relative to a window: `win = { relative = <winid>, split = "below" \| "right" \| ... }` via `nvim_open_win` split config. | Compose under the history only. |
| `window_options = { wrap = true, ... }` applied after the defaults. | Wrapped history. |
| Keyed inline spinners: `Spinner.inline(view, key, line_fn)` sets a `virt_text` extmark updated alone every 80 ms; `Spinner.stop_inline(view, key)`. | Several pending sends/uploads at once without re-rendering the view. |
| `Buffer:replace_component(predicate, node)` re-renders one tagged item in place. | Echo replacing a pending line, an edit or delete arriving. |
| LICENSE (MIT), `v0.1.0` at the imported state, `v0.2.0` after. | wuphf (public, MIT) depends on it. |

### Lua layout (`clients/nvim/`)

```text
plugin/wuphf.lua          -- :Wuphf command + completion, load guard
lua/wuphf/init.lua        -- setup(), opts merge, public API
lua/wuphf/config.lua      -- defaults + merged table (the only copy)
lua/wuphf/rpc.lua         -- sidecar job, handshake, request/notify dispatch
lua/wuphf/state.lua       -- chats, messages per chat, dedupe, unread, mutes (pure)
lua/wuphf/render.lua      -- message/chat → nvim-ui components (pure)
lua/wuphf/echo.lua        -- optimistic send matching (pure)
lua/wuphf/notify.lua      -- vim.notify / desktop, focus tracking
lua/wuphf/media.lua       -- open/save/attach helpers
lua/wuphf/ui/{tab,chats,history,compose}.lua
lua/wuphf/highlights.lua
doc/wuphf.txt
tests/*.lua               -- nvim --headless -l
```

## Steps

0. **nvim-ui**: LICENSE + `v0.1.0`; the additions above with smoke tests; README; `v0.2.0`; push.
1. **Media auth**: the observer token on `MediaTransport` (`wuphf-cli`), tests that it is accepted and that an unset token adds nothing.
2. **Shared client crate** `wuphf-observer-client`: `ObserverClient` from `wuphf-tui` plus media upload/download; `wuphf-tui` uses it.
3. **`wuphf-nvim` sidecar**: msgpack-RPC on stdio, the table above, reconnect with backoff, progress; tests against an in-process observer; nix package.
4. **Lua core**: config, rpc + handshake, state, render, tab with list/history/compose, send + reply + echo, follow, paging, redraw; headless tests.
5. **Attachments**: open/save, attach + upload progress.
6. **Notifications, mutes, unread**.
7. **Packaging, CI, docs**: nix package includes `wuphf-nvim`, CI job for Lua tests (pinned Neovim 0.10), `doc/wuphf.txt`, wiki page, README link.

## Verification

- `cargo test -p wuphf-observer-client -p wuphf-nvim -p wuphf-tui`, and the media auth test in `wuphf-cli`.
- `nvim --headless --clean -l clients/nvim/tests/run.lua` (needs nvim-ui on the runtimepath: the test runner clones the pinned tag into the test cache).
- nvim-ui: `nvim --headless --clean -l tests/smoke.lua`.
- Live: owner, over the tunnel to a deployed host.

## Execution notes

Executed 2026-12-12, all on `main` (wuphf not pushed).

| Step | Commit | Notes |
|---|---|---|
| 0 | nvim-ui `3ca27f4` (`v0.1.0`), `e58a077` (`v0.2.0`), pushed | `component_lines` spans one component (the matching ancestor node), not a run of adjacent matches: with a broad predicate adjacent items had merged, and `replace_component` would have swallowed neighbours. A tab view also drops `tabnew`'s empty placeholder buffer. 43 smoke checks, on Neovim 0.12.6 and 0.10.2. |
| 1 | `8da34d9` | `part_tokens` (`wuphf-runtime::auth`) builds both the media and the lifecycle token sets; the lifecycle chain it replaces already took the observer token. Config doc + `config/example.toml` regenerated. |
| 2 | `0aa6383` | `ClientError::Status` is boxed (clippy `result_large_err`). The extension → kind/MIME table is in-crate (no mime crate in the workspace). `testing::FakeCore` serves observer + media, records sends, echoes them, and stops/restarts on its address. |
| 3 | `1337949` | rmpv's serde serializer writes structs as positional arrays; shapes go through `serde_json::Value` so Lua gets keyed tables. Progress is throttled to ~1 % steps. `wuphf-nvim` joins the nix package, `build-release.sh` and `WUPHF_BINARIES` (skipped where not installed). |
| 4–6 | `5588ac7` | One commit: the tab controller wires attachments, notifications and mutes directly. Compose attach is `<M-a>` (and `<M-x>` drops the last file), not `a`: compose is an editable buffer, where `a` is append. `history.render = "full"` was not added (the owner chose the key, the command and resize as triggers). Time formats must have no spaces (`formatlistpat` aligns wrapped lines on the header). 39 headless specs (fake session incl. "incremental equals full render" after every update; the real sidecar binary), on 0.12.6 and 0.10.2. |
| 7 | this commit | `.github/workflows/nvim.yml` (specs on v0.10.4 and stable; the real-sidecar spec skips there), `doc/wuphf.txt`, wiki (Components, Getting started), README layout. |

Not run: a full `cargo test --workspace`, the nix build (CI), a live test over
the tunnel. Tests run: `cargo test -p wuphf-observer-client -p wuphf-nvim
-p wuphf-tui -p wuphf-settings -p wuphf-update`, `wuphf-runtime` auth tests,
`cargo clippy` on the new crates, `cargo check -p wuphf-cli`.
