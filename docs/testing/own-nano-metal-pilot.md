# Own Nano Metal pilot (macOS arm64)

A hidden, default-off pilot runs Cohere Transcribe 2 Nano on Voicetypr's own
Metal runtime (`cohere-worker`, source in `tools/cohere-speech-runtime`)
instead of the Core ML sidecar. It has no UI and adds no model to the list. It
applies only on Apple Silicon, only when the selected model is
`cohere-transcribe-2-nano-8bit` or `cohere-transcribe-2-nano-full`, and only
for a take of at most 30 minutes with one of the 14 Cohere languages chosen.
Every other take, and every take with the flag off, goes to Core ML exactly as
before. A take over 35 s is decoded in chunks of at most 35 s, cut at the
quietest point near the end of each, one after another on the resident worker.
The chunk texts are joined with nothing for `ja` and `zh` and with a space
otherwise.

## Side-load the files

The hosted source is not set yet (MOI-1455), so the app never downloads these.
With Voicetypr stopped, put the files in
`~/Library/Application Support/com.ideaplexa.voicetypr/models/parakeet/cohere-nano-metal/`:

| File | Bytes | SHA-256 |
| --- | ---: | --- |
| `nano-decoder-q4.gguf` | 798780288 | `4b66294f4f5fee709151d5f15859972992a3f57a2afbb402f4a0e1ec08b3de6e` |
| `ctc_head_w_f16_16385x1024.bin` | 33556480 | `a7d605ca3ae2c9fadf50e92050bdb46a9510bbcf6b029196fb885475f4300f14` |
| `ctc_head_b_f32_16385.bin` | 65540 | `85196644ffc4724016f2e739504df34eef635beb2077daf200854080dadfe9ab` |

The two head files are optional: without them, or if either fails its check,
the worker decodes plain greedy N8, which gives the same text a little slower.
Put `"labs_own_nano_metal": true` in the `settings` store and start the app.
Remove the key, or set it to `false`, with the app stopped to turn it off.
Generic settings saves keep the stored key.

## What happens on a take

The pilot is active while the flag is on, the selected model is one of the two
Nano models, the side-loaded model file is there at its pinned size, and the
speech language is one of the 14 (automatic language, the empty choice, is
not). Otherwise nothing changes: Core ML preloads and serves as with the flag
off, and no worker starts. The app re-checks this where it preloads models:
at start and when settings are saved.

While the pilot is active, the worker is the only model resident: the app does
not preload Core ML or load it before a take, and a Core ML model the sidecar
still holds (from a download in Settings, or another model's preload) is
unloaded. When a settings change makes the pilot inactive (another model,
automatic language), the worker stops on the same bounded path as quit and
Core ML preloads; when the pilot becomes active again, the worker starts on
the next take.

The first pilot take of a session checks every file's exact size and SHA-256
once, starts the worker, loads the model and runs a one-second silent warm-up.

A **fallback** is a worker failure before the first decoded token: a rejected
file, a worker that does not start or load, an error, a crash, a timeout or
bad output. The worker is asked to exit (and killed if it does not, within the
same bounds as quit), then Core ML loads and runs that same take, which is
slower by Core ML's cold load (the pill shows the usual "preparing" note when
that load runs long). The rest of the session stays on Core ML and the worker
is not started again. A worker that dies between takes, or is killed because it
hung on a cancel, also ends the pilot for the session. Restart the app to try
again, for example after repairing the files.

**Routing** is a take the active pilot still cannot serve by design: one over
30 minutes (counted as `routed_long`), or a language that arrives with the
request (a LAN request with none, or one outside the 14), or audio it cannot
take. It goes the same way as a fallback (worker stopped, Core ML loaded for
that take, the session stays on Core ML) but is counted apart. A cancel that
lands during the first take's checks or load ends that take, stops the
half-loaded worker and ends nothing else.

For a single-chunk take (35 s or less), a failure after the first token or a
partial result is never retried in the other engine; the take ends with its
typed error. For a multi-chunk take (over 35 s), nothing reaches the user until
the last chunk is done, so any chunk failure other than a cancel discards the
partial text, retires the pilot for the session and reruns the full take on
Core ML. A cancel never falls back to Core ML. A cancel that the worker does not
acknowledge within 100 ms kills the worker, as does a worker that stops reading
its input. On quit the worker is stopped before analytics shut down, and it
exits by itself if the app's end of its stdin closes.

Each pilot take writes one log line, `NANO_METAL_TAKE`, with numbers and fixed
words only (engine, spec, frames, tokens, passes, accepted, encode and decode
milliseconds). A take that goes to Core ML writes the session's counts,
`fallbacks`, `routed_long` and `routed_other`, and no reason. No text, audio,
path or language reaches a log.

The flag does not become a default while either inactive-by-setting or
per-take routing exists. Language detection in the worker is a follow-up under
MOI-1598; long takes up to 30 minutes now run in chunks.

## What CI and hardware prove

Native CI builds the worker from the pinned whisper.cpp plus the checked-in
patch (hash-verified), runs its protocol and process tests, and checks the
packaged arm64 binary answers `ready`. The release job signs it with the
hardened runtime and no entitlements and fails unless the notarization ticket
lists it. The exact-output golden (`tools/cohere-speech-runtime/tests/golden.rs`)
and the real-model cancel test need the side-loaded model and run on a Mac.
Real flag-on dictation, back-to-back takes with the pill, sleep and wake with a
loaded worker, and cold load on 8 GB and 16 GB Macs remain hardware checks.
