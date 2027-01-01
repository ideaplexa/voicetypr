# Parakeet Swift Sidecar

Native macOS transcription sidecar using FluidAudio SDK and Apple Neural Engine.

## Overview

This Swift sidecar replaces the previous 123MB Python/MLX implementation with a lightweight 1.2MB native binary that:

- Uses FluidAudio SDK for CoreML-based transcription
- Leverages Apple Neural Engine for hardware acceleration
- Communicates with Tauri via JSON over stdin/stdout
- Downloads models on-demand (no bundling required)

## Requirements

- macOS 14.0+ (Sonoma or later)
- Swift 6.0+
- Xcode 16 Command Line Tools

## Building

### Automated Build (via Tauri)

The sidecar is automatically built when running `pnpm tauri:dev` or `pnpm tauri build` thanks to the integration in `src-tauri/build.rs`.

### Manual Build

```bash
# Build release binary
./build.sh

# Build debug binary
./build.sh debug

# Output will be in dist/parakeet-sidecar-<target-triple>
```

### V3 and Ultra dictionary checks

Use `build.sh` for the TDT search. It overlays FluidAudio 0.18.8 at compile time.
Standalone SwiftPM builds leave native bias off. Normal requests accept at most
25 scoped personal spellings via `personal_vocabulary`. The desktop Labs setting
controls whether Rust sends them. The benchmark launches a separate process
with `--tdt-bias-benchmark` to test 120 entries through the same decoder.

Run these in the sidecar directory with both models installed. The fixture
check compares the full text, including case and punctuation, on the three
numbered FluidAudio clips and the near-match clip. It uses macOS Samantha
speech for technical recall and checks that single and grouped entries
preserve correctly spelled names. It reports the FLEURS surname separately.

```bash
./build.sh release
dist/parakeet-sidecar --tdt-bias-harness
python3 check-tdt-bias.py
```

For human recall and extra absent-list checks, use the same public LibriSpeech
subset as FluidAudio's vocabulary fixtures (CC BY 4.0, V. Panayotov, G. Chen,
D. Povey and S. Khudanpur). This requires FFmpeg and DuckDB. Across the 70 clips
with eligible words, the check counts distinct reference words per clip with
six or more letters, up to 25 per clip. The saved spellings are lowercase.
It requires a gain in exact matches without losing any previously recognized
target, and identical text with 120 distractors.

```bash
curl -fL -o .tmp/sample.parquet https://huggingface.co/datasets/hf-internal-testing/librispeech_asr_dummy/resolve/5be9148/clean/validation-00000-of-00001.parquet
uv run --no-project --python 3.13 --with duckdb python check-tdt-bias.py --librispeech .tmp/sample.parquet
```

## Architecture

### Communication Protocol

The sidecar communicates via JSON messages on stdin/stdout:

#### Commands (Rust → Swift)

```json
// Download and load model
{"type": "load_model", "model_id": "parakeet-tdt-0.6b-v3", "model_version": "v3", "force_download": true}

// Transcribe audio file
{"type": "transcribe", "audio_path": "/path/to/audio.wav", "language": "en"}

// Get sidecar status
{"type": "status"}

// Delete model files
{"type": "delete_model", "model_id": "parakeet-tdt-0.6b-v3", "model_version": "v3"}

// Unload model from memory
{"type": "unload_model"}

// Shutdown sidecar
{"type": "shutdown"}

// Local Light: per-token tagger probabilities from a compiled Core ML model,
// loaded on first use and dropped after idle_seconds. model_path must name a
// tagger.mlmodelc. Core ML compiles it once into a ~536 MiB CPU program under
// ~/Library/Caches/<process>/com.apple.e5rt.e5bundlecache and reuses it on the
// next load (macOS may purge it); the sidecar keeps one such entry, for the
// tagger in use, and sweeps the rest after each load and at launch. Light's
// footprint on a Mac: ~553 MiB of model files (536 MiB tagger, 17 MiB tokenizer) plus that ~536 MiB entry.
// A dev build running beside the installed app can share that cache folder (same
// process name), so each sweeps the other's tagger entry and the next load
// there recompiles; accepted while Light is a Labs flag.
// See docs/reports/2026-12-11-local-light-leftovers.
{"type": "light_tag", "model_path": "/path/to/tagger.mlmodelc", "input_ids": [2, 1000, 1], "idle_seconds": 120}
```

#### Responses (Swift → Rust)

```json
// Status response
{"type": "status", "loadedModel": "parakeet-tdt-0.6b-v3", "modelVersion": "v3"}

// Transcription response
{
  "type": "transcription",
  "text": "transcribed text here",
  "segments": [],
  "language": "en",
  "duration": 5.2
}

// Local Light response: row-major [tokens, 7] punctuation and [tokens, 4]
// case probabilities, little-endian f32, base64
{"type": "light_probs", "tokens": 3, "punct_b64": "...", "case_b64": "..."}

// Local Light while the model loads in the background (it never blocks other
// commands); the take keeps its text and a later request gets probabilities
{"type": "light_warming"}

// Error response
{
  "type": "error",
  "code": "model_not_loaded",
  "message": "Please download model first"
}
```

### Model Storage

FluidAudio manages model caching automatically:

- `~/Library/Application Support/FluidAudio/`
- `~/Library/Application Support/parakeet-tdt-0.6b-v3-coreml/`
- `~/Library/Caches/FluidAudio/`

Models are downloaded once (~500MB) and reused across app launches.

## Integration with Tauri

### Configuration

`src-tauri/tauri.conf.json`:
```json
{
  "bundle": {
    "externalBin": [
      "../sidecar/parakeet-swift/dist/parakeet-sidecar"
    ]
  }
}
```

### Capabilities

`src-tauri/capabilities/macos.json`:
```json
{
  "permissions": [
    {
      "identifier": "shell:allow-spawn",
      "allow": [
        { "name": "parakeet-sidecar", "sidecar": true },
        { "name": "parakeet-sidecar-aarch64-apple-darwin", "sidecar": true }
      ]
    },
    {
      "identifier": "shell:allow-stdin-write",
      "allow": [
        { "name": "parakeet-sidecar", "sidecar": true },
        { "name": "parakeet-sidecar-aarch64-apple-darwin", "sidecar": true }
      ]
    }
  ]
}
```

### Rust Integration

The sidecar is spawned via `ParakeetClient` in `src-tauri/src/parakeet/sidecar.rs`:

```rust
let client = ParakeetClient::new("parakeet-sidecar");
let response = client.send(&app, &ParakeetCommand::Status {}).await?;
```

## Development

### Testing the Sidecar

```bash
# Build the sidecar
./build.sh

# Test status command
echo '{"type":"status"}' | ./dist/parakeet-sidecar-aarch64-apple-darwin

# Expected output:
# {"type":"status","loaded_model":null,"model_path":null,"precision":null,"attention":null}
```

### Debugging

Enable debug logging by running the sidecar with commands directly:

```bash
# Test transcription
./dist/parakeet-sidecar-aarch64-apple-darwin /path/to/audio.wav
```

## Troubleshooting

### Build Errors

**Error**: `error: unable to find utility "xcrun"`
**Solution**: Install Xcode Command Line Tools:
```bash
xcode-select --install
```

**Error**: `No such module 'FluidAudio'`
**Solution**: Clean and rebuild:
```bash
rm -rf .build Package.resolved
swift build -c release
```

### Runtime Errors

**Error**: `model_not_loaded`
**Solution**: Download the model first via the UI Settings → Download button

**Error**: `file_not_found`
**Solution**: Ensure audio file exists and is in a supported format (WAV, MP3, M4A, etc.)

## Performance

- Binary size: **1.2MB** (vs 123MB Python version)
- Memory usage: ~100MB during transcription
- Transcription speed: Real-time on Apple Silicon with ANE
- Model download: One-time ~500MB (managed by FluidAudio)

## License

Same as Voicetypr parent project.
