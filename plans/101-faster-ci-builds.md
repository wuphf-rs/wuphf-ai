# Plan 101: Faster CI builds: crane for Rust, a source per Go package

## Status

- **Priority**: P2
- **Effort**: S
- **Depends on**: —
- **Planned at**: `68e9152`, 2026-12-05 (written as built)
- **Category**: nix, CI

## Why

A `nix` run took about 17.5 minutes (run `47267746276`, x86_64):

| Package | Time | Why |
|---|---|---|
| `wuphf-whatsapp-rust` | 14.0 min | ~300 crates, the `wacore` stack included, recompiled on every push |
| `wuphf-server` (+ TUI) | 13.1 min | ~350 crates; wuphf's own start 5.4 min in |
| `wuphf-whatsapp` / `wuphf-telegram` | 4.8 / 3.9 min | rebuilt whenever any Go module changed |

`rustPlatform.buildRustPackage` compiles the dependencies inside the same
derivation as wuphf's crates, so Cachix never holds them alone and any change
to a crate recompiles all of them, on both architectures. All Go packages
shared one source (every Go module), so a change to one connector rebuilt all
six, competing with the Rust builds for the runner's four cores.

## Owner decisions (2026-12-05)

| # | Decision |
|---|---|
| 1 | **Rust builds with crane**: dependencies in their own derivation. |
| 2 | **Each Go package gets only its own sources.** |
| 3 | The release profile stays as it is (no slower binaries for faster CI); larger runners are not bought. |

## Design (as built)

- `flake.nix`: the `crane` input (it has no inputs of its own). `packages.nix`
  takes `craneLib` (`crane.mkLib pkgs`) from the packages and the overlay.
- `nix/packages.nix`:
  - **wuphf-server**: `craneLib.buildDepsOnly serverArgs` and
    `craneLib.buildPackage (serverArgs // { cargoArtifacts = …; })`. Both share
    `serverArgs` (`--locked -p wuphf-cli -p wuphf-tui`, protobuf), so the
    second never rebuilds the first.
  - **wuphf-whatsapp-rust**: the same shape. Its workspace is nested, so
    `cargoLock`/`cargoToml` name `connectors/whatsapp-rust`, and a
    `postUnpack` starts both builds there (crane's FAQ, "workspace not at
    source root"). `RUSTC_BOOTSTRAP=1` is in the shared args.
  - Git dependencies (botconf, the `wacore` stack) are fetched by rev from
    the lock files, as `allowBuiltinFetchGit` did.
  - **Go**: `goSource module` is the module, `connectors/shared` and
    `proto/go`, which are all the local modules every `go.mod` replaces. The
    vendor hashes are unchanged (recomputed from placeholders).

## Verified locally (no package built)

- Every package and the NixOS module check evaluate.
- Editing `crates/wuphf-core/src/lib.rs` changes `wuphf-server`'s derivation
  but neither dependency derivation (`wuphf-server-deps`,
  `wuphf-whatsapp-rust-deps`).
- Editing the Telegram connector rebuilds `wuphf-telegram` only: `wuphf-misc`
  is unchanged.

## Expected

- **The first run after this** builds everything, the dependency derivations
  included, about as slow as before, and pushes them to Cachix.
- **Later runs** whose lock files are unchanged fetch the dependencies, and
  compile only wuphf's crates and the Go packages that changed. Estimate: a
  core change about 5–7 min, with `wuphf-cli`'s compile and link as the
  floor; a single-connector change a few minutes.
- A lock file change (or a version bump in `Cargo.toml`, which crane's
  dependency build reads) rebuilds that package's dependencies once.

## STOP conditions

- The first CI run fails in a crane derivation. Read its log. The nested
  workspace (`postUnpack`) and the git dependencies are the likely spots.
  Fix it, or revert to `buildRustPackage` for that package alone.

## Rollback

Revert the commit: the flake input, the two Rust derivations and `goSource`
go back. Nothing else depends on them.
