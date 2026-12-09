#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 5 ]]; then
  echo 'usage: scaling.sh CLI MODEL MANIFEST NEW_OUTPUT_DIR THREADS' >&2
  exit 1
fi
cli=$1 model=$2 manifest=$3 output=$4 threads=$5
case "$threads" in 1|2|4|8) ;; *) exit 1 ;; esac
umask 077
mkdir "$output"
lscpu > "$output/lscpu.txt"
cat /proc/self/status | grep '^Cpus_allowed_list:' > "$output/affinity.txt"
cat /proc/loadavg > "$output/load-before.txt"
grep '^cpu ' /proc/stat > "$output/cpu-before.txt"
sha256sum "$cli" "$model" "$manifest" > "$output/inputs.sha256"
"$cli" "$model" rowq8 ggml-pinned "$manifest" "$output/output.jsonl" --threads "$threads" 2> "$output/profile.txt"
cat /proc/loadavg > "$output/load-after.txt"
grep '^cpu ' /proc/stat > "$output/cpu-after.txt"
python3 - "$output/output.jsonl" <<'PY'
import json, statistics, sys
rows = [json.loads(line) for line in open(sys.argv[1])]
assert len(rows) == 100
assert len({r['clip_id'] for r in rows}) == 100
print(json.dumps({'clips': len(rows), 'threads': sorted({r['threads'] for r in rows}),
                  'mean_inference_ms': statistics.mean(r['inference_ms'] for r in rows)}))
PY
