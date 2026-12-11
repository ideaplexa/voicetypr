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
# Run the lib test binary the "Rust tests" step just linked. Any cargo call here
# could rerun build scripts and relink it (about 20 minutes on a macOS runner).
deps="${CARGO_TARGET_DIR:-target}/debug/deps"
test_bin=$(find "$deps" -maxdepth 1 -type f -perm -u+x -name 'voicetypr_lib-????????????????' \
  -exec stat -f '%m %N' {} + | sort -rn | head -n 1 | cut -d ' ' -f 2-)
if [[ -z $test_bin ]]; then
  echo "::error::No voicetypr_lib test binary in $deps; run cargo test --workspace first" >&2
  exit 1
fi
echo "Using $(basename "$test_bin")"
for test in \
  eager_window_local_batch_matches_bytes_on_cpu_fixture \
  eager_off_cpu_backend_keeps_stock_final_on_cpu_fixture \
  eager_cancel_after_committed_window_delivers_nothing_on_cpu_fixture \
  eager_tap_overflow_reports_tap_gap_on_cpu_fixture \
  eager_quit_closes_admission_and_delivers_nothing_on_cpu_fixture; do
  if ! result=$("$test_bin" "$test" --ignored --color never); then
    printf '%s\n' "$result" | tail -n 40 >&2
    echo "::error::Whisper CPU fixture test failed: $test" >&2
    exit 1
  fi
  if ! grep -Eq "^test ([[:alnum:]_]+::)*${test} \.\.\. ok$" <<< "$result" ||
    ! grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' <<< "$result"; then
    printf '%s\n' "$result" | tail -n 40 >&2
    echo "::error::Expected exactly one passing Whisper CPU fixture test: $test" >&2
    exit 1
  fi
  echo "Passed Whisper CPU fixture test: $test"
done
