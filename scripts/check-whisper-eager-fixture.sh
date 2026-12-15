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
harness=""
if [[ $# -gt 0 ]]; then
  harness=$(jq -Rner --arg manifest "$PWD/Cargo.toml" '
    [inputs | fromjson? | objects | select(.reason == "compiler-artifact" and
      .manifest_path == $manifest and .target.name == "voicetypr_lib" and
      .profile.test and .executable) | .executable]
    | if length == 1 then .[0] else error("Expected one voicetypr_lib test harness") end
  ' "$1")
  echo "Using $(basename "$harness")"
fi

for test in \
  overlap_discards_when_post_roll_holds_speech \
  eager_window_local_batch_matches_bytes_on_cpu_fixture \
  eager_off_cpu_backend_keeps_stock_final_on_cpu_fixture \
  eager_cancel_after_committed_window_delivers_nothing_on_cpu_fixture \
  eager_tap_overflow_reports_tap_gap_on_cpu_fixture \
  eager_quit_closes_admission_and_delivers_nothing_on_cpu_fixture \
  eager_admits_only_past_window_and_lookahead_on_cpu_fixture \
  eager_and_preview_take_turns_on_the_model_on_cpu_fixture; do
  if [[ -n "$harness" ]]; then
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
done
