# Cohere Transcribe 2 Nano (`cohere-worker`)

Voicetypr's own runtime for Cohere Transcribe 2 Nano, run as
a separate warm process. The app ships only the Apple Silicon Metal build, behind the hidden `labs_own_nano_metal` pilot. It is a
process and not a library because the app's whisper-rs already links its own
static ggml, and two ggml copies cannot share one binary.

- **Model** (side-loaded; no hosted source yet): `nano-decoder-q4.gguf`
  (798,780,288 bytes, converted from CohereLabs/cohere-transcribe-2.0-nano,
  Apache-2.0) and the optional CTC draft head
  `ctc_head_w_f16_16385x1024.bin` + `ctc_head_b_f32_16385.bin`. The app
  admits them by exact size and SHA-256 before it starts a load.
- **Decode**: Rust frontend (128-bin log-mel), Metal resident encoder,
  decoder partition 1, GPU greedy N8. With the head, spec-v1: a CTC prefix
  scorer drafts up to three tokens and one verifier pass checks k = 4, 2 or 1
  positions (confidence >= 0.7, >= 0.35, else 1). A draft only changes how many
  positions a pass checks, so the token ids are greedy N8's exactly
  (`tests/golden.rs`). Without the head it decodes plain N8.
  `VT_NANO_SPEC_WIDTH` (1 to 8, default 4, read once) changes the largest k
  for measurements.
- **Verifier graphs**: kept per take, one per (k, 128-position span), at most
  12, least recently used dropped first; reset or the end of the take frees
  them. Rebuild-per-pass stays as the reference they match byte for byte.
- **Limits**: at most 35 s of audio (3,501 encoder frames) and 506 tokens. A
  token cap is the error `decode_limit`, never a truncated result.

## Build

```
bash tools/cohere-speech-runtime/build.sh   # Apple Silicon macOS only
```

`native/upstream/fetch.sh` (Windows: `fetch.ps1`) checks out whisper.cpp at
45acbbae461c975622bdb6093176b6ddabd1b9ff, applies
`native/upstream/whisper.cpp-45acbba-cohere-metal.patch` (its SHA-256 is pinned in
the script) and verifies every changed upstream file against
`native/resident-upstream-hashes.json`; CMake refuses any other tree. The
worker is built in the configuration the speed measurements used: the
command-buffer extension build with runtime profiling off. Output is
`dist/cohere-worker-aarch64-apple-darwin`, replaced only when its bytes change.
## Backends

| Cargo feature | Backends | Targets |
| --- | --- | --- |
| none | none; the worker reports no backend (protocol tests) | any |
| `cpu` | ggml CPU | macOS, Windows x64 |
| `metal` (includes `cpu`) | Metal, CPU | `aarch64-apple-darwin` |

A Metal build uses Metal; a CPU build uses CPU. `VT_COHERE_BACKEND=cpu` (or
`metal`) overrides this, mainly to test CPU on a Mac. A Metal device that
cannot start fails the load; there is no silent fall back to the slower CPU.

CPU runs the same resident encoder and greedy N8 graphs with plain ggml ops
(decoder partition 0, no spec-v1; the draft head is ignored), on one thread per
physical core (performance cores on Apple), at most 8. An op the backend lacks
ends the load `unsupported_backend` in the warm-up take. x86 builds stop at
SSE4.2; `-DVT_CPU_AVX2=ON` is a CMake option that no Cargo build sets.
The app's own Windows whisper.cpp is built with AVX2
(`.github/actions/ggml-cpu-baseline`), so this worker is slower than it could
be there; ggml's runtime ISA dispatch needs shared backend libraries
(`GGML_BACKEND_DL`), which this static build does not use.

On an M-series Mac, CPU time is almost all the encoder's F16 x F32 dot
products; the Q4_K decoder is about 2% and convolution under 1%.
`GGML_LLAMAFILE` gave identical text and no measured gain. `GGML_CPU_REPACK` is
on by default but does nothing here: the weights are not allocated in its
buffer type, and it covers none of the F16 ones.

## Windows x64 CPU pilot

No installer ships the Windows worker. With the app closed, a tester puts
`cohere-worker.exe` (CPU build) beside `voicetypr.exe` and `nano-decoder-q4.gguf`
in `models\parakeet\cohere-nano-metal` under the app's data folder, then sets
`labs_own_nano_metal: true` in the settings store. On a CPU with AVX2 the app
then lists Cohere Transcribe 2 Nano (8-bit); it has no live preview, needs a
chosen language, and no other engine takes over a failed take.

On macOS CPU only:

```
export VT_COHERE_UPSTREAM="$PWD/tools/cohere-speech-runtime/.upstream"
tools/cohere-speech-runtime/native/upstream/fetch.sh "$VT_COHERE_UPSTREAM"
cargo build --release --locked --features cpu --bin cohere-worker \
  --manifest-path tools/cohere-speech-runtime/Cargo.toml
```

CI builds, tests and lints the Windows worker through
`.github/actions/cohere-cpu-worker`.

On Windows x64 (PowerShell; MSVC Build Tools, CMake, git and Python 3):

```
$env:VT_COHERE_UPSTREAM = "$PWD\tools\cohere-speech-runtime\.upstream"
tools\cohere-speech-runtime\native\upstream\fetch.ps1 $env:VT_COHERE_UPSTREAM
cargo build --release --locked --features cpu --bin cohere-worker `
  --manifest-path tools\cohere-speech-runtime\Cargo.toml
```

`native/CMakeLists.txt` builds the static library `vt_cohere_native` behind the
C interface in `native/nano.h` (UTF-8 paths). It takes `VT_BACKEND_METAL`
(default on for Apple) and `VT_BACKEND_VULKAN` (default off; no Nano kernels
yet). CPU is always built.

## Benchmark

`cohere-bench` is a developer tool that is neither staged nor shipped. After
`build.sh`:

```
export VT_COHERE_UPSTREAM="$PWD/tools/cohere-speech-runtime/.upstream" MACOSX_DEPLOYMENT_TARGET=14.0
cargo build --release --locked --features metal --target aarch64-apple-darwin \
  --manifest-path tools/cohere-speech-runtime/Cargo.toml --bin cohere-worker --bin cohere-bench
cohere-bench --manifest clips.json --model-dir <dir> --out report.json \
  [--mode worker|inproc] [--worker <path>] [--warmup 1] [--reps 3] [--include-text]
python3 tools/cohere-speech-runtime/bench/wer.py report.json
```

The manifest is `{"clips": [{"id", "language", "path", "reference"?}]}`, where
`path` is mono 16 kHz f32le PCM relative to the manifest. `--mode worker`
drives a `cohere-worker` (by default the one beside the bench) over the
protocol, so `--worker` can point at an older build for comparison. `--mode
inproc` needs the `metal` feature. The report has median and p95 times per
clip and their sums; transcripts and references go into it only with
`--include-text`, which `wer.py` needs, and are never printed.

## Protocol (version 1)

One child per app session. Requests are UTF-8 JSON lines on stdin, at most
64 KiB, each with `"v":1`, a `type` and an `id`: a canonical decimal
positive integer, strictly increasing. Responses are JSON lines on stdout with
`"v":1` and the request's `id`. Stdout carries nothing else: descriptor 1 is
pointed at stderr before native code runs, and ggml's logger is silenced.
Stderr carries no text, audio, path or key; the app discards it.

| Request | Fields | Responses |
| --- | --- | --- |
| `load` | `model_path`, optional `head_weights` + `head_bias` (absolute) | `loaded` {`spec`, `load_us`} after a one-second silent warm-up take, or `error` |
| `transcribe` | `language` (one of ar de el en es fr it ja ko nl pl pt vi zh), `samples`; the line is followed by exactly `samples` little-endian f32 PCM values (mono 16 kHz) | `first_token` as soon as the decoder has one, then `result` {`text`, `stats`} or `error` {`code`, `first_token`} |
| `cancel` | `target_id` | `cancel_ack` {`target_id`, `draining`} at once; the target then ends `cancelled` |
| `shutdown` | | `bye`, then exit 0 |

`ready` {`protocol`, `worker_id`, `backend`: `"metal"`, `"cpu"` or null} is printed at
start. One load or take runs at a time; another gets `error` `busy`. A
malformed line, a missing id, a reused id or a PCM frame longer than 35 s is
`fatal` and the worker exits 65, because it cannot find the next request.
EOF on stdin exits at once, so the worker never outlives the app. Every exit
skips C++ static destructors so no Metal teardown races it.

`stats` are numbers only: `frames`, `tokens`, `passes`, `accepted`, `spec`,
`frontend_us`, `encode_us`, `decode_us`, `total_us`. Error codes:
`unsupported_backend`, `load_failed`, `memory`, `model_loaded`,
`model_not_loaded`, `busy`, `shutting_down`, `invalid_request`,
`unsupported_language`, `invalid_audio`, `input_too_large` (frontend
refusal), `decode_failed`, `decode_limit`. A cancelled take ends with
`cancelled`, not an error. A panic inside the runtime, during a load or a take, exits the worker (70).

## Tests

`cargo test` runs the protocol tests and the process tests
(`worker_never_writes_non_protocol_stdout`, EOF exit, fatal exit). The
exact-output golden, the cached-verifier parity test (Metal only) and the
real-model cancel test need the side-loaded model and the public FLEURS clips; see
`tests/golden.rs`.

## Licences

`NOTICE` (shipped beside the app; it carries the whisper.cpp / ggml MIT licence,
also in `native/LICENSE.ggml`) and
`LICENSE.Apache-2.0` (the Cohere architecture reference) ship with the source.
