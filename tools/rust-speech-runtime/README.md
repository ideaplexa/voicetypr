# Rust speech runtime spike — not application code

This owns the greedy TDT walk and session lifecycle in Rust. It reuses
**upstream whisper.cpp's Parakeet frontend and encoder/predictor/joint graphs**
over ggml through a small C++ bridge. It is not a pure-Rust tensor engine.
The bridge includes the pinned upstream translation unit to expose internal
step functions; that dependency on private internals is deliberate for a
throwaway spike, not an acceptable stable production API.

| Input | Pin |
|---|---|
| Native source | `ggml-org/whisper.cpp` at `45acbbae461c975622bdb6093176b6ddabd1b9ff` |
| Original weights | `nvidia/parakeet-tdt-0.6b-v3`, `.nemo` SHA-256 `3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d` |
| Conversion | Upstream converter, F16 matrices and F32 exceptions; legacy GGML, **not GGUF** |
| Licence | Upstream MIT; original NVIDIA weights CC-BY-4.0. Attribution: NVIDIA Parakeet TDT 0.6B v3, converted by Voicetypr to mixed F16/F32, no endorsement |
| Audio | Existing VOIC-33 router corpus, 100 real clips; mono 16 kHz WAV, at most 60 seconds |

## Preparation

All paths below are local only. Do not upload artifacts, hypotheses, references
or audio. The `prepare.py fetch` command deletes a failed-hash download.
Conversion deletes the re-downloadable source archive after safe extraction,
so the transient disk budget does not retain two originals plus a conversion.
Do not rerun conversion after deletion without fetching again.

```sh
df -h /Volumes/1tb-drive
python3 prepare.py fetch
/Volumes/1tb-drive/developer/oss/.moi1324/venv/bin/python prepare.py convert
python3 prepare.py manifest
```

## Build and run

Run only after host load is safe. Every cargo invocation uses the crew wrapper.
The measurement task is the reason for this local build; this is not an app test.

```sh
export VOIC36_UPSTREAM=/Volumes/1tb-drive/developer/oss/.voic36/whisper.cpp
export CARGO_BUILD_JOBS=3
~/.capy/drive/captain-vt-cap/handoffs/crew-cargo.sh build --release -j 3
```

Arguments: backend (`cpu` or `metal`), decoder (`rust` or upstream `native`),
model, input manifest, **new** private output file, optionally `--threads N`
(1–64; default 3). Each row records the selected thread count. The output JSONL contains
transcripts and token IDs for local scoring; it is a data artifact, never a log.
Stdout contains numeric aggregates only. Errors are closed codes, not paths.
The native backend's logging callback is disabled before model loading.
The model's exact SHA-256 is verified before native loading. Rows also carry a
SHA-256 of the actual decoded mono 16 kHz F32-LE samples (domain prefix
`pcm-f32le-16000-mono-v1\0`), not merely a caller-supplied clip label.

```sh
W=/Volumes/1tb-drive/developer/oss/.voic36
B=/Volumes/1tb-drive/developer/oss/.crew-target/release/voicetypr-speech-spike
/usr/bin/lockf -k /Volumes/1tb-drive/developer/oss/.crew-gpu.lock \
  "$B" metal rust "$W/parakeet-v3-f16.bin" "$W/manifest.jsonl" "$W/metal-rust.jsonl"
```

`probe.py` is the instrumented equivalent: it acquires a BSD flock, verified
against macOS `/usr/bin/lockf` (held: exit 75; released: exit 0), samples host load
and the shared quiet-window marker every 250 ms, and reports conditions separately
from timings. It kills and waits only its own child on timeout or interruption.
`compare-timing.py` provides the non-quiet fallback: 12 fixed router clips,
rotating engine order, one warmup per clip/engine, second-call timings, ratios
only. Its Core ML sidecar is a separate benchmark instance, never the installed
app; Whisper is Homebrew whisper.cpp 1.9.6, Turbo F16, Metal, beam 5/best-of 5.

`evaluate.mjs` validates a single run for WER or an explicit decoder/backend pair
for token parity. Run `node --test run-validation.test.mjs` for the three
regression cases. A comparison cannot reuse the same file or substitute another
decoder, model, clip label, or decoded audio digest.

Run `native` on the same model/inputs to check token identity of the Rust walk,
then CPU and Metal against each other and the existing Core ML V3 row. That
upstream-native comparison alone is **not** proof of model parity with NVIDIA
or Core ML. Measure load and first inference separately. A second process load
is filesystem-cache warm, not a true cold-boot measurement.

| Explicit limitations | Consequence |
|---|---|
| No general model parser / app admission | Only the exact hash-pinned self-converted artifact is accepted |
| No cancellation or long-form streaming API | Not suitable for the app yet |
| Graph can partition between GPU and CPU | `metal` verifies a GPU is present, not every operation resident on it |
| CPU defaults to three threads, BLAS off | Select `--threads N` explicitly for a different profile |
| Windows x64 requires AVX2/FMA/F16C, no Metal | Build with `RUSTFLAGS="-C target-feature=+crt-static"` and `--no-default-features`; C/C++ runtime is static, never `-march=native`; execution belongs to the laptop thread |
| Windows output privacy | Protected owner-rights DACL on creation; actual volume must support persistent ACLs, otherwise fail before writing data |
| Native internals may change | Pin exactly; replace with a supported step ABI before production |
| No Cohere/Q4 implementation | This spike cannot establish the 2B memory or WER gate |

The design and measured results belong in the Captain's `reports/VOIC-36.md`.

The upstream Parakeet frontend has a known final-frame discrepancy from current
NeMo (extra STFT frame normalization/masking). Native/Rust identity on this graph
is therefore implementation parity, **not NVIDIA numerical parity**. Keep that
independent oracle gate for the own-kernel stage.
