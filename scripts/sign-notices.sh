#!/usr/bin/env bash
# Sign release/notices.toml (plan 097) with wuphf's release key, writing
# release/notices.toml.minisig. Every core checks it against
# release/minisign.pub, under the trusted comment "wuphf notices".
#
#   scripts/sign-notices.sh
#
# The key: $MINISIGN_KEY, else ~/.minisign/wuphf-release.key. Run inside the
# nix dev shell (minisign is in it), then commit both files and push main.
set -euo pipefail

readonly REPO="$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)"
readonly KEY="${MINISIGN_KEY:-$HOME/.minisign/wuphf-release.key}"
readonly FEED="$REPO/release/notices.toml"

if [ ! -f "$KEY" ]; then
    echo "no signing key at $KEY (set MINISIGN_KEY)" >&2
    exit 1
fi
minisign -S -s "$KEY" -m "$FEED" -x "$FEED.minisig" -t "wuphf notices" \
    -c "wuphf developer notices"
# Refuse to leave a signature the cores would refuse.
minisign -V -q -p "$REPO/release/minisign.pub" -m "$FEED" -x "$FEED.minisig"
echo "signed release/notices.toml; commit it with release/notices.toml.minisig" >&2
