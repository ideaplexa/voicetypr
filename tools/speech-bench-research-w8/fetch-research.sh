#!/usr/bin/env bash
# Materialises the VOIC-41 research runtime this wrapper links, from one pinned
# commit, and refuses any tree other than the pinned one.
set -euo pipefail
COMMIT=0bbb75a5a94ef03e27e2c268f3effc64cfc5dc0f
TREE=bcca57172d92b59c251155f6f6be9c3d34bf3f29
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(git -C "$here" rev-parse --show-toplevel)"
git -C "$repo" cat-file -e "$COMMIT^{commit}" 2>/dev/null || git -C "$repo" fetch --no-tags --depth=1 origin "$COMMIT"
actual="$(git -C "$repo" rev-parse "$COMMIT:tools/rust-speech-cpu")"
[ "$actual" = "$TREE" ] || { echo "RESEARCH_TREE_MISMATCH" >&2; exit 1; }
rm -rf "$here/research"
mkdir -p "$here/research"
git -C "$repo" archive "$COMMIT" tools/rust-speech-cpu | tar -x -C "$here/research"
echo "research runtime $COMMIT tree $TREE"
