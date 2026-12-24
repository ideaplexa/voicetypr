#!/usr/bin/env bash
# CI: the headless RC rows (back-to-back and a take over 60 s) on a debug build
# under its own identifier, against public LibriSpeech clips and Whisper base.en.
# `ci.sh faults` runs the fault rows instead: a full disk at each point of a
# take, and on macOS the Parakeet sidecar stalling and dying (on the test
# sidecar, fake-parakeet.py). Nothing here touches a real Voicetypr profile.
# Prints counts and timings only.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "rc-check requires a disposable GitHub Actions runner"; exit 2; }

MODE="${1:-rows}"
case "$MODE" in rows|faults) ;; *) echo "usage: ci.sh [rows|faults]"; exit 2 ;; esac
ID=com.ideaplexa.voicetypr.rccheck
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK="${RUNNER_TEMP:-$ROOT/.tmp}/rc-check"
TARGET="${CARGO_TARGET_DIR:-$ROOT/src-tauri/target}"
EXE=voicetypr
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) EXE=voicetypr.exe ;; esac
MODEL_URL=https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.en.bin
MODEL_SHA256=a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002
mkdir -p "$WORK"

sha256() { node -e 'process.stdout.write(require("crypto").createHash("sha256").update(require("fs").readFileSync(process.argv[1])).digest("hex"))' "$1"; }

if [ "${RC_CHECK_SKIP_BUILD:-0}" != "1" ] || [ ! -x "$TARGET/debug/$EXE" ]; then
  echo "::group::Build the debug app as $ID"
  (cd "$ROOT/src-tauri" && TAURI_CONFIG="{\"identifier\":\"$ID\",\"bundle\":{\"externalBin\":[]},\"plugins\":{\"updater\":{\"endpoints\":[\"https://127.0.0.1:9/never.json\"]}}}" cargo build --bin voicetypr)
  echo "::endgroup::"
fi

MODEL="$WORK/ggml-base.en.bin"
if [ ! -f "$MODEL" ] || [ "$(sha256 "$MODEL")" != "$MODEL_SHA256" ]; then
  curl -fsSL --retry 4 -o "$MODEL" "$MODEL_URL"
fi
[ "$(sha256 "$MODEL")" = "$MODEL_SHA256" ] || { echo "base.en does not match its pinned hash"; exit 1; }

node "$ROOT/scripts/rc-check/fetch-clips.mjs" --out "$WORK/clips"
node "$ROOT/scripts/rc-check/seed-profile.mjs" --identifier "$ID" --engine whisper --model base.en --whisper-model "$MODEL"

case "$EXE" in
  *.exe) PY=$(command -v python || command -v python3) ;;
  *) PY=$(command -v python3 || command -v python) ;;
esac
"$PY" -I "$ROOT/scripts/real-speech/trial_stub.py" --port 4025 &
STUB=$!
trap 'kill $STUB 2>/dev/null || true' EXIT
export VOICETYPR_API_URL=http://127.0.0.1:4025/api/v1
for _ in $(seq 1 50); do
  curl -fs -X POST "$VOICETYPR_API_URL/trial/status" >/dev/null && break
  sleep 0.2
done

clipboard_get() {
  case "$EXE" in
    *.exe) powershell -NoProfile -Command Get-Clipboard ;;
    *) pbpaste ;;
  esac
}
SENTINEL="rc-check-sentinel-$RANDOM$RANDOM"
case "$EXE" in
  *.exe) powershell -NoProfile -Command "Set-Clipboard -Value '$SENTINEL'" ;;
  *) printf '%s' "$SENTINEL" | pbcopy ;;
esac

status=0
EXTRA_ARGS=()
if [ "$MODE" = faults ]; then
  ROWS=fault-disk
  export VOICETYPR_RC_FAIL_LOG=1
  OUT="$WORK/faults.jsonl"
  if [ -n "${RC_CHECK_RETRY_WAIT_MINUTES:-}" ]; then
    EXTRA_ARGS+=(--retry-wait-minutes "$RC_CHECK_RETRY_WAIT_MINUTES")
  fi
else
  ROWS=back-to-back,long
  OUT="$WORK/results.jsonl"
fi
rm -f "$OUT"
node "$ROOT/scripts/rc-check/rc-check.mjs" --bin "$TARGET/debug/$EXE" --launch \
  --clips "$WORK/clips" --rows "$ROWS" \
  --bounds "$ROOT/scripts/rc-check/bounds.ci.json" --out "$OUT" "${EXTRA_ARGS[@]}" || status=$?

# The hang row needs the Parakeet sidecar, which only macOS has. The test
# sidecar takes the real one's place beside the debug binary, and the app sees
# Parakeet V3 as downloaded through placeholder model folders (runner only).
if [ "$MODE" = faults ] && [ "$EXE" = voicetypr ]; then
  unset VOICETYPR_RC_FAIL_LOG
  HANG=$(mktemp -d "$WORK/hang.XXXXXXXX")
  export HOME="$HANG/home"
  MODELS="$HOME/Library/Application Support/FluidAudio/Models/parakeet-tdt-0.6b-v3"
  mkdir -p "$MODELS"/{Preprocessor,Encoder,Decoder,JointDecisionv3}.mlmodelc
  : > "$MODELS/parakeet_vocab.json"
  cp "$TARGET/debug/$EXE" "$HANG/$EXE"
  cp "$ROOT/scripts/rc-check/fake-parakeet.py" "$HANG/parakeet-sidecar"
  chmod +x "$HANG/parakeet-sidecar"
  export VOICETYPR_FAKE_PARAKEET_PLAN="$WORK/fake-parakeet-plan.json"
  node "$ROOT/scripts/rc-check/seed-profile.mjs" --identifier "$ID" --engine parakeet --model parakeet-tdt-0.6b-v3
  node "$ROOT/scripts/rc-check/rc-check.mjs" --bin "$HANG/$EXE" --launch \
    --clips "$WORK/clips" --rows fault-hang \
    --bounds "$ROOT/scripts/rc-check/bounds.ci.json" --out "$OUT" || status=$?
fi

if [ "$(clipboard_get | tr -d '\r\n')" != "$SENTINEL" ]; then
  echo "rc-check: the clipboard changed during the takes"
  status=1
fi
# Fault rows write History and kept audio on purpose (--persist).
if [ "$MODE" = rows ]; then
  node "$ROOT/scripts/rc-check/check-profile.mjs" --identifier "$ID" || status=1
fi

if [ -n "${GITHUB_STEP_SUMMARY:-}" ] && [ -f "$OUT" ]; then
  node "$ROOT/scripts/rc-check/summary.mjs" "$OUT" >> "$GITHUB_STEP_SUMMARY" || true
fi
exit $status
