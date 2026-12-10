#!/usr/bin/env bash
# One development pair sweep for .github/workflows/arm64-m1-pair.yml.
# Usage: m1-pair-sweep.sh THREADS LABEL. Reads PRIV (private inputs, rows) and
# OUT (shareable files) from the environment; writes OUT/score-LABEL.json only.
# Prints the calibration summary and done/total counters, never clip data.
set -euo pipefail
threads=$1
label=$2
here=$(cd "$(dirname "$0")/.." && pwd)
bin="$here/target/release/speech-bench"
case "$threads" in
  [1-9] | 10) ;;
  *) echo "::error::Thread count outside the harness range 1..10"; exit 1 ;;
esac

umask 077
baseline="$PRIV/baseline-$label.json"
rows="$PRIV/rows-$label.jsonl"
rm -f "$baseline" "$rows"

summary=$("$bin" calibrate --threads "$threads" --out "$baseline")
echo "calibration: $summary"
baseline_sha=$(printf '%s' "$summary" | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["baseline_sha256"])')

"$bin" run --threads "$threads" \
  --manifest "$PRIV/corpus/router.jsonl" --manifest-sha256 "$ROUTER_SHA256" \
  --references "$PRIV/corpus/truth.jsonl" --references-sha256 "$TRUTH_SHA256" \
  --ort-lib "$PRIV/ort/libonnxruntime.1.28.0.dylib" --ort-models "$PRIV/ort-models" \
  --baseline "$baseline" --baseline-sha256 "$baseline_sha" \
  --out "$rows" \
  --own-engine rowq8 --own-model "$PRIV/w8-pack.bin" --own-math fast \
  --own-backend neon-dotprod --own-placement neutral \
  --warmup 1 --repeats 2 --tolerance 0.05

python3 -I "$here/score.py" "$rows" --development-retry > "$PRIV/score-$label.tmp"
mv "$PRIV/score-$label.tmp" "$OUT/score-$label.json"
cat "$OUT/score-$label.json"
