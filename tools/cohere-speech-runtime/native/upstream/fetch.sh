#!/usr/bin/env bash
# Materialise the pinned whisper.cpp ggml with Voicetypr's Metal patch.
# Usage: fetch.sh <directory>
# The directory is reused when it already holds the verified tree, so an
# unchanged checkout is never refetched, repatched or rebuilt.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dest="${1:?usage: fetch.sh <directory>}"
revision=45acbbae461c975622bdb6093176b6ddabd1b9ff
patch="$here/whisper.cpp-45acbba-cohere-metal.patch"
patch_sha256=c6de32e5270e8a63c86f46dc6490d5b80ccccfa2df99eba022d9db284ada2d12
verify="$here/../verify-resident-upstream.py"

actual=$(shasum -a 256 "$patch" | cut -d' ' -f1)
[[ "$actual" == "$patch_sha256" ]] || { echo "upstream patch hash mismatch" >&2; exit 1; }

if [[ -d "$dest/.git" ]] && python3 "$verify" "$dest" 1 2>/dev/null; then
  exit 0
fi
[[ ! -e "$dest" ]] || { echo "$dest exists and is not the verified upstream; remove it first" >&2; exit 1; }
mkdir -p "$dest"
git -C "$dest" init -q
git -C "$dest" fetch -q --depth 1 https://github.com/ggml-org/whisper.cpp.git "$revision"
git -C "$dest" -c advice.detachedHead=false checkout -q FETCH_HEAD
[[ "$(git -C "$dest" rev-parse HEAD)" == "$revision" ]] || { echo "upstream revision mismatch" >&2; exit 1; }
git -C "$dest" apply --whitespace=nowarn "$patch"
python3 "$verify" "$dest" 1
