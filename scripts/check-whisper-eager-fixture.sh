#!/usr/bin/env bash
set -euo pipefail

: "${JFK_URL:?Missing JFK fixture URL}" "${JFK_SHA256:?Missing JFK fixture SHA-256}"
: "${MODEL_URL:?Missing model fixture URL}" "${MODEL_SHA256:?Missing model fixture SHA-256}"
if [[ ! "$JFK_SHA256" =~ ^[0-9a-f]{64}$ || ! "$MODEL_SHA256" =~ ^[0-9a-f]{64}$ ]]; then
  echo '::error::Invalid Whisper fixture SHA-256 pin' >&2
  exit 1
fi

fixture_dir=$(mktemp -d "${RUNNER_TEMP:?Missing runner temp directory}/whisper-eager.XXXXXXXX")
trap 'rm -rf -- "$fixture_dir"' EXIT

download_pinned() {
  local url=$1 sha256=$2 name=$3 seconds=$4 actual
  curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --max-time "$seconds" --output "$fixture_dir/$name" "$url"
  actual=$(shasum -a 256 < "$fixture_dir/$name")
  if [[ ${actual%% *} != "$sha256" ]]; then
    echo "::error::Whisper fixture SHA-256 mismatch: $name" >&2
    return 1
  fi
}

download_pinned "$JFK_URL" "$JFK_SHA256" jfk.wav 60
download_pinned "$MODEL_URL" "$MODEL_SHA256" ggml-tiny.en.bin 300
export VOICETYPR_TEST_WHISPER_MODEL="$fixture_dir/ggml-tiny.en.bin"
export VOICETYPR_TEST_SPEECH_WAV="$fixture_dir/jfk.wav"

cd "$(dirname "$0")/../src-tauri"
# CI passes the current workspace run's Cargo messages. Select the one library
# harness it actually built, never a glob that can match a stale binary.
test=eager_window_local_batch_matches_bytes_on_cpu_fixture
if [[ $# -gt 0 ]]; then
  harness=$(jq -Rner --arg manifest "$PWD/Cargo.toml" '
    [inputs | fromjson? | objects | select(.reason == "compiler-artifact" and
      .manifest_path == $manifest and .target.name == "voicetypr_lib" and
      .profile.test and .executable) | .executable]
    | if length == 1 then .[0] else error("Expected one voicetypr_lib test harness") end
  ' "$1")
  command=("$harness" "$test")
else
  command=(cargo test --workspace --locked --lib "$test" --)
fi

# Native whisper.cpp diagnostics can contain decoded tokens and fixture paths.
if ! result=$("${command[@]}" --ignored --color never 2>/dev/null); then
  echo "::error::Whisper CPU fixture test failed: $test" >&2
  exit 1
fi
if ! grep -Eq "^test ([[:alnum:]_]+::)*${test} \.\.\. ok$" <<< "$result" ||
  ! grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' <<< "$result"; then
  echo "::error::Expected exactly one passing Whisper CPU fixture test: $test" >&2
  exit 1
fi
echo "Passed Whisper CPU fixture test: $test"
