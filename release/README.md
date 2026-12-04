# Releases

A tag `vX.Y.Z` publishes a release on GitHub
(`.github/workflows/release.yml`): every binary for linux `x86_64` and
`aarch64`, named `<binary>-linux-<arch>`, plus `SHA256SUMS` and its minisign
signature `SHA256SUMS.minisig`, whose trusted comment is `wuphf vX.Y.Z`.
`wuphf-server update` installs a download only when its SHA-256 is in a
`SHA256SUMS` that `minisign.pub` (built into `wuphf-server`) signed for that
very release.

## Making a release

Write `release/notes/X.Y.Z.md` first (see `release/notes/README.md`) and
commit it: the release script refuses to tag without it.

```sh
nix develop -c scripts/release.sh 0.2.0    # sets the versions, commits, tags v0.2.0
git push origin HEAD v0.2.0                # the workflow builds and publishes
```

## The release key (once)

The workflow signs with the secret key; this directory holds the public one.
Until `minisign.pub` holds a key, no release can be installed by
`wuphf-server update` (it refuses what it cannot check).

```sh
# In the dev shell (minisign is in it). -W: no password; the secret lives in
# GitHub's secret store, which is what protects it.
minisign -G -W -p release/minisign.pub -s ~/.minisign/wuphf-release.key
```

Then:

1. Commit `release/minisign.pub`.
2. Add the secret key's contents as the repository secret
   `MINISIGN_SECRET_KEY` (Settings → Secrets and variables → Actions).
3. Keep a copy of the secret key offline: a lost key means a new one, and
   binaries built before the change keep trusting the old key only, so they
   need one manual install (or `[updates.wuphf] public_key`) to move on.

## Release notes and developer notices (plan 097)

Both reach the owner's notice chats (`notify`). The owner can turn either
off (`notices.release_notes`, `notices.developer`).

- **Release notes**: `release/notes/X.Y.Z.md` is built into `wuphf-server`.
  The first start at a new version sends the notes of every version since the
  one that database last ran. A fresh install gets none. A database from
  before plan 097 gets the current version's note only.
- **Developer notices**, for anything between releases: add a `[[notice]]`
  to `release/notices.toml` (the format is in the file), then:

  ```sh
  nix develop -c scripts/sign-notices.sh   # signs with ~/.minisign/wuphf-release.key
  git add release/notices.toml release/notices.toml.minisig
  git commit -m "notices: …" && git push origin main
  ```

  Every core reads the file from `main` 2 minutes after it starts and then
  every 6 hours. It sends each notice whose `versions` matches its own
  version, once. A core refuses the whole file unless the release key signed
  it under the trusted comment `wuphf notices`, and a test
  (`the_published_feed_reads_and_is_signed_with_the_release_key`) fails until
  the file is re-signed after an edit. Never reuse an id. Remove a notice once
  it no longer matters.
