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
  --runs "$DATA/runs/med-dictate/runs.jsonl" --tool "$TARGET/release/spoken-punctuation-cli"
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
