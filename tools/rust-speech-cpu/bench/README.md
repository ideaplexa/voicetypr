# WIP CPU performance handoff

This branch freezes the final canonical four-lane selected-math source,
including the fixed-worker executor. It is not a shipping engine or a claim
of beating ONNX Runtime. No app behavior is changed.

Build on Linux x86-64:

```sh
cargo +1.91.1 build --release --locked --features host
cargo +1.91.1 test --release --locked --features host --lib
```

Run the 100-clip manifest at each precision (200 outputs, not 200 distinct
clips), then compare with the frozen reference files using
`tests/compare-platform.mjs`. It checks exact token/text/integer decisions and
F32-bit margins, not whole JSONL hashes containing runtime timings.

```sh
target/release/rust-speech-cpu "$F32" f32 ggml-pinned "$MANIFEST" "$NEW_F32" --threads 1
target/release/rust-speech-cpu "$Q8" rowq8 ggml-pinned "$MANIFEST" "$NEW_Q8" --threads 1
node tests/compare-platform.mjs "$REFERENCE_F32" "$REFERENCE_Q8" "$NEW_F32" "$NEW_Q8"
```

For new scaling runs, use `bash bench/scaling.sh CLI MODEL MANIFEST NEW_DIR N`.
Wrap that script in `taskset -c ...` to select physical cores from **your**
host's `lscpu -e`; never assume consecutive logical CPUs are distinct cores.
Use reverse-order repetitions and compare output semantics before quoting
speed. The script refuses an existing output directory and never deletes
old measurements. JSONL outputs contain public transcripts; do not dump them
to logs. Stage profiling is separate from uninstrumented timing.

Exact historical round-2 reproduction uses the separately frozen profile
source archive `fixedworkers-hostwall-profile.tar.gz`, SHA256
`81586fea940de36ff43891739e5db3ec5c4bd755e78b89847263e1a34f7fc702`.
It predates selected-math pinning; do not overlay its old numerical sources on
this branch or use its old golden outputs as the current math gate. Extract
it into separate scratch, build its crate, capture stderr for each100-clip
run, then `python3 bench/summarize.py PROFILE_ONE PROFILE_FOUR`. The summarizer
asserts exclusive-stage reconciliation; dispatch inclusive wall is diagnostic
and must not be added again. Historical tables and exact artifact/runner
locations are in Captain Drive `handoffs/VOIC-36/parakeet-cpu-handover.md`.

The original README's "Mac200 pending" and "performance parked" statements
are historical: the final Mac/Linux/Windows frozen200 gate passed; the founder
reopened performance work9Dec under MOI-1519. That does not grant permission
to weaken precision, the accuracy gate, or the pinned arithmetic contract.
