#!/usr/bin/env bash
# Builds cohere-worker for Apple Silicon and stages it for Tauri's externalBin
# as dist/cohere-worker-aarch64-apple-darwin.
#
# VT_COHERE_UPSTREAM: where the pinned, patched whisper.cpp lives (default
# .upstream here); native/upstream/fetch.sh reuses a verified checkout.
# The staged binary is replaced only when its bytes change and keeps the built
# binary's mtime, so an unchanged worker never dirties the app's next build.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || { echo "cohere-worker builds only on Apple Silicon macOS" >&2; exit 1; }
export VT_COHERE_UPSTREAM="${VT_COHERE_UPSTREAM:-$here/.upstream}"
export MACOSX_DEPLOYMENT_TARGET=14.0
"$here/native/upstream/fetch.sh" "$VT_COHERE_UPSTREAM"
cargo build --release --locked --features metal --bin cohere-worker \
  --target aarch64-apple-darwin --manifest-path "$here/Cargo.toml"
target_dir="${CARGO_TARGET_DIR:-$here/target}"
built="$target_dir/aarch64-apple-darwin/release/cohere-worker"
staged="$here/dist/cohere-worker-aarch64-apple-darwin"
mkdir -p "$here/dist"
if ! cmp -s "$built" "$staged"; then
  cp -p "$built" "$staged"
fi
ln -sfn cohere-worker-aarch64-apple-darwin "$here/dist/cohere-worker"
