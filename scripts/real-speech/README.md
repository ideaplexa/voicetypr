# Real-speech accuracy sample

Public, real recorded speech for judging engines. Audio is downloaded into a
folder outside the repository and never committed. Never use
`perf-corpus/synthetic` or any TTS audio for accuracy.

| Set | What | Licence | Script |
|---|---|---|---|
| FLEURS test, 8 languages × 100 clips | Read Wikipedia sentences with cased, punctuated references; the same 100 sentences in every language | [CC-BY-4.0](https://huggingface.co/datasets/google/fleurs), Conneau et al., "FLEURS", arXiv:2205.12446 | `fetch_fleurs.py` (clip ids pinned in `fleurs-clips.json`) |
| corti/med-dictate, de (9) and fr (7) | Real dictated medical notes with spoken punctuation ("Komma", "virgule") | CDLA-Permissive-2.0 plus an evaluation-only addendum: never train on it, never send it to a provider that may train on it | `fetch_med_dictate.py` |

Cite med-dictate as: Nix et al., "Symphony for Speech-to-Text: Supporting
Real-Time Medical Voice Interfaces", arXiv:2605.16545, 2026.

## Rerun

Never point the harness at an installed Voicetypr: each CLI call is a process
of that app. Build your own debug CLI under its own identifier instead. Debug
builds check the trial at `VOICETYPR_API_URL`, so `trial_stub.py` stands in
for the licence backend; release builds ignore that variable.

```bash
DATA="/path/outside/the/repo"            # audio, models and run logs
TARGET="/path/to/your/cargo-target"
ID=com.ideaplexa.voicetypr.measure

python3 -I scripts/real-speech/fetch_fleurs.py --out "$DATA/corpus/fleurs"
uv run scripts/real-speech/fetch_med_dictate.py --out "$DATA/corpus/med-dictate"

bash sidecar/parakeet-swift/build.sh release
(cd src-tauri && CARGO_TARGET_DIR="$TARGET" TAURI_CONFIG="{\"identifier\":\"$ID\"}" cargo build --bin voicetypr)
# Whisper files go in "$HOME/Library/Application Support/$ID/models/" as large-v3.bin and
# large-v3-turbo.bin (catalog URLs and checksums in src-tauri/src/whisper/manager.rs).
# Parakeet models load from ~/Library/Application Support/FluidAudio/Models.

python3 -I scripts/real-speech/trial_stub.py --port 4025 &
export VOICETYPR_API_URL=http://127.0.0.1:4025/api/v1
PAIRS=parakeet:parakeet-tdt-0.6b-v3,parakeet:nemotron-multilingual-1120ms,whisper:large-v3-turbo,whisper:large-v3
node scripts/perf-harness.mjs --corpus "$DATA/corpus/fleurs" --pairs "$PAIRS" --bin "$TARGET/debug/voicetypr" --reps 1 --out "$DATA/runs/fleurs"
node scripts/perf-harness.mjs --corpus "$DATA/corpus/med-dictate" --pairs "$PAIRS" --bin "$TARGET/debug/voicetypr" --reps 1 --out "$DATA/runs/med-dictate"

# Spoken punctuation: a post-hoc replay of the app's own Rust stage on the CLI output.
(cd tools/spoken-punctuation-cli && CARGO_TARGET_DIR="$TARGET" cargo build --release)
node scripts/real-speech/score_spoken_punctuation.mjs --corpus "$DATA/corpus/med-dictate" \
  --runs "$DATA/runs/med-dictate/runs.jsonl" --tool "$TARGET/release/spoken-punctuation-cli" \
  --out "$DATA/runs/med-dictate/spoken-punctuation.json"
```

Cloud engines need a key stored for that identifier. Add their pairs (for
example `soniox:stt-async-v6`) only when one is, and keep med-dictate away
from providers that keep audio for training. The CLI reads that identifier's
own settings (default: filler removal and Polish off). The CLI's cloud file
route uses the model saved in settings, not `--model`, so check it.

The harness appends every run to `runs.jsonl` in `--out` (use one folder per
corpus and binary). A stopped run resumes where it left off, failed runs are
retried, and `--score-only` rebuilds the report without transcribing. Reports
hold reference and output text and local paths: keep them outside the repo.
Speed from a debug build is not what users get.

## Unified four-slice benchmark scoreboard

`benchmark_4slice.mjs` does not transcribe. It scores run JSONL that is already
on disk, writes `scoreboard.json` (`schema_version: 1`) and `scoreboard.md`,
and marks every omitted slice or unevaluable gate `NOT-RUN` rather than filling
in a score. Accuracy input is real recorded speech only: a corpus/manifest path
containing `synthetic` or a `tts`/`text-to-speech` path segment, a row with
`synthetic: true` or `tts: true`, or `source: "tts"` is a hard error. Because
reports can sit next to sensitive run output, `--out` is also a hard error
inside any Git worktree.

```bash
OUT="/path/outside/the/repo/scoreboard"
node scripts/real-speech/benchmark_4slice.mjs --out "$OUT" \
  --fleurs-runs "$DATA/runs/fleurs/runs.jsonl" --fleurs-corpus "$DATA/corpus/fleurs" \
  --baseline whisper:large-v3 \
  --spontaneous-runs "$DATA/runs/spontaneous/runs.jsonl" \
  --spontaneous-manifest "$DATA/corpus/spontaneous/manifest.jsonl" \
  --domain-runs "$DATA/runs/domain/runs.jsonl" \
  --domain-manifest "$DATA/corpus/domain/manifest.jsonl" \
  --packs legal-de,software-dev \
  --spoken-punct-json "$DATA/runs/med-dictate/spoken-punctuation.json" \
  --latency-runs "$DATA/runs/stopwatch/latency.jsonl"
```

Every slice is optional independently. Accuracy runs use the harness row shape
(`engine`, `model`, `file`, `rep`, `lang`, `status`, `text`); failed rows score
as the empty output the user received, and the last `OK` retry wins. Manifests
may be JSONL, a JSON array, or an object with `rows`/`manifest`/`clips`/`items`
and need `file`, `lang` and `reference`. Slice 2 also reads optional `accent`
and `style` tags and reports WER/CER by engine, language and accent.

- **Slice 1, EU 8 read speech:** corpus-level WER and CER per
  `en,de,fr,es,it,pt,nl,pl`, macro-averaged with equal language weights.
  `--baseline engine:model` adds a same-clip paired bootstrap of candidate minus
  baseline ΔWER; positive numbers are worse. The blueprint flag is the 95%
  interval upper bound at most **+0.3 pp**. It remains `NOT-RUN` unless every
  EU8 language has every manifest clip covered with a uniform repetition count,
  so a convenient subset cannot become a gate pass.
- **Slice 3, domain terms:** control rows have no `pack`/`packs` field (or an
  empty list); treatment rows name their enabled pack(s) in `pack`, `packs` or
  `enabled_dictionary_packs`. Pack terms come from
  `src-tauri/crates/transcript-text/src/packs.rs` (`--packs-rs` overrides it).
  Target-term accuracy is normalized punctuation-aware term-occurrence recall
  where a pack term occurs in the reference; error reduction is treatment
  minus control in percentage points. Language-specific packs are scored only
  on utterances whose base language they apply to (`universal` packs apply
  everywhere), the same rule as `packs.rs`. On utterances with none of that
  pack's terms, absent-term harm is corpus ΔWER (pack minus control); the
  VOIC-47 ceiling is **0.15 pp**.
- **Slice 4, latency/RSS:** rows carry `platform`, `engine`, `model`,
  `audio_sec`, `stop_to_text_ms`, `text_to_landing_ms`, `landing_to_posted_ms`,
  `stop_to_posted_ms`, `peak_rss_mb` and `delivery_outcome`. The report computes
  p50/p95/p99 per `(platform, engine, model)`. The 5 s gate cohort is
  `4.5 <= audio_sec < 5.5`: Mac fast p50/p95 ≤ **150/300 ms**, Mac 2B ≤
  **450/800 ms**, Windows CPU ≤ **350/650 ms**; peak RSS must be ≤ **2560 MB**.
  `large-v3` non-turbo and model names containing `2b` are classed as Mac 2B,
  other macOS models as fast, and non-GPU Windows as CPU; an optional
  `gate_class` row value (`mac-fast`, `mac-2b`, `windows-cpu`) overrides that
  inference. Benchmark rows are expected to post: any outcome other than
  `pasted`, missing/non-monotonic posted-stage telemetry, or an explicit
  dropped/partial-text flag counts toward the zero-anomaly gate.
- `--spoken-punct-json` is the summary JSON optionally written by
  `score_spoken_punctuation.mjs --out`; only its aggregate rows are copied into
  the scoreboard.

Gate failures are reported in the scoreboard but do not make the CLI fail; bad
input, synthetic/TTS data and an unsafe `--out` do.

## Replay: text-only stages in CI

`perf-corpus/real-speech/fleurs-replay.jsonl` holds the FLEURS references and
the four on-device engines' outputs from the VOIC-25 run (800 sentences,
CC-BY-4.0 text, no audio, no med-dictate, no cloud output; attribution in
`perf-corpus/real-speech/README.md`). Two `cargo test` suites replay it with no
models, audio or keys and pin their counts per language in a baseline next to
it. They run wherever `cargo test` runs (native CI on ready pull requests,
`pnpm test:backend` locally), so a change to the cleanup guard or to spoken
punctuation shows its effect in the pull request's diff:

| Test | Measures | Baseline |
|---|---|---|
| `ai::real_speech_guard_tests` | The cleanup guard on real engine output: engine output returned unchanged or turned into the reference (15% WER or less), which it should let through, and meaning changes it catches (one digit changed, a negation dropped or added, the sentence returned in another language whole or from halfway) | `guard-baseline.json` |
| `voicetypr-core` `spoken_punctuation_controls_tests` | Hand-written control sentences: mark names used as words ("Das Komma fehlt.") must stay, dictated commands must convert | `spoken-punctuation-baseline.json` |

When a change moves a number on purpose, accept it with
`cd src-tauri && VOICETYPR_UPDATE_BASELINE=1 cargo test --lib -- real_speech_guard_tests && VOICETYPR_UPDATE_BASELINE=1 cargo test -p voicetypr-core spoken_punctuation_controls_tests`
and commit the baseline. The controls are invented text that tests the rules,
not speech accuracy. Rebuild the fixture after a new engine run with
`node scripts/real-speech/build_replay_fixture.mjs --runs <out>/runs.jsonl --corpus <dir>/fleurs --out perf-corpus/real-speech/fleurs-replay.jsonl`.

## Cleanup: heuristic changed-meaning flags

`--cleanup <provider:model,...>` sends every transcript of a run through the
app's own Polish path (`voicetypr polish-eval` in live mode with `--record`)
and checks each cleaned text against its transcript: numbers written, negation
words, a lean to another language, or most content words lost
(`meaning.mjs`). The report adds a flag rate per input engine and language over
polished outputs; skips and fallbacks to the plain transcript are counted on
their own. Every flag is a lead for a hand check, and a swapped role or an
antonym is never flagged, so it becomes a changed-meaning rate only once the
flagged outputs and a sample of the unflagged ones are read. `--cleanup-judge <provider:model>` adds polish-eval's model
judge to its own scorecard in `<out>/cleanup/`.

It needs a Polish key: export `OPENAI_API_KEY` (or `GROQ_API_KEY`, and so on for
the provider named) before running, and the harness hands it to the debug CLI
as `VOICETYPR_AI_API_KEY_<PROVIDER>`, which only debug builds read. It costs one
Polish call per transcript Polish does not skip, so up to clips × engines
(3,200 for FLEURS on the four local engines), plus one judge call each with
`--cleanup-judge`. A recording is published only when every transcript came
back and is reused only for the same transcripts, model and judge; delete
`<out>/cleanup/` to clean again. Recordings hold transcript text, so the stage
refuses an `--out` inside a Git worktree, and it refuses corpora whose licence
is evaluation-only (med-dictate).
