# voicetypr-mobile-ffi

Standalone, panic-safe C ABI over `voicetypr-core` for mobile SDKs, iOS
keyboard extensions and Android JNI apps. It wraps the exact offline Rust
writing brain (`deterministic::run_deterministic`, correction learning,
`remote_protocol` Phase 4.5 TLS wire types, the supported-language table and
the `sync_profile` cross-device contract)
without Tauri, audio code or any desktop dependency.

The crate lives outside the desktop workspace and depends only on
`voicetypr-core`, `voicetypr-tinyasr` (vendored zero-dep Apache-2.0 Rust
runtime), `serde` and `serde_json`, so building it never touches
`src-tauri/Cargo.lock`. It builds as `staticlib` and `cdylib`.

## ABI

- Header: [`include/voicetypr_core.h`](include/voicetypr_core.h)
- Swift module map: [`include/module.modulemap`](include/module.modulemap)
  (`module VoicetyprCore`)
- ABI version: `VOICETYPR_CORE_ABI_VERSION = 1`, also returned by
  `voicetypr_core_abi_version()`.
- Every JSON entry point takes a NUL-terminated UTF-8 JSON string and returns
  an owned UTF-8 JSON envelope:

```json
{ "ok": true, "data": { } }
```

```json
{ "ok": false, "error": "null_input" }
```

- Fixed error codes: `null_input`, `invalid_utf8`, `invalid_json`,
  `internal_error`, `internal_panic`, `invalid_stamp` (HLC advance only).
  Errors never echo transcript text,
  inputs or panic messages.
- The `voicetypr_core_sync_*` exports are additive, so the ABI version stays 1.
- Every non-NULL `char *` return must be freed with
  `voicetypr_core_string_free(ptr)` (safe no-op on NULL).
- All entry points catch unwinds; no panic crosses the C boundary.

## Exports and payloads

| Function | Input | `data` |
| --- | --- | --- |
| `voicetypr_core_abi_version()` | — | `uint32_t` ABI version (not JSON) |
| `voicetypr_core_run_deterministic(input_json)` | `DeterministicInput` | `DeterministicOutcome` |
| `voicetypr_core_extract_corrections(before_json)` | `{"before": "...", "after": "..."}` | `[{"heard": "...", "word": "..."}]` |
| `voicetypr_core_parse_remote_status(status_json)` | `StatusResponse` | `{supports_streaming, supports_paste_at_cursor, protocol_version, engine, model, machine_id, tls_fingerprint}` |
| `voicetypr_core_parse_remote_transcribe(response_json)` | `TranscribeResponse` | `{text, duration_ms, model, transcript_language?, delivered?}` (optional fields omitted when absent) |
| `voicetypr_core_remote_protocol_constants()` | — | `{protocol_version, headers, delivery, license_refusal_codes, license_refusal_messages}` |
| `voicetypr_core_supported_languages()` | — | `[{"code": "...", "name": "..."}]` sorted by code |
| `voicetypr_core_sync_validate_record(record_json)` | `SyncRecord` | `{"valid": true}` or `{"valid": false, "reason": "..."}` |
| `voicetypr_core_sync_merge_batch(input_json)` | `{"local": [...], "incoming": [...]}` | `{records, applied, unchanged, rejected, local_rejected}` |
| `voicetypr_core_sync_entity_id(input_json)` | tagged by `kind` (below) | `{"id": "..."}` |
| `voicetypr_core_sync_hlc_advance(input_json)` | `{local, remote?, now_ms, device_id}` | `Hlc` `{wall_ms, counter, device_id}` |
| `voicetypr_asr_open(config_json, out_handle)` | `{model_path, vad_path, lid_path?, para_path?, threads?, beam_size?, context_phrases?, context_score?}` | `{languages, chunk_ms, has_lid, has_para, beam_size, threads}` + opaque handle |
| `voicetypr_asr_close(handle)` | opaque handle or NULL | — |
| `voicetypr_asr_transcribe_wav(handle, request_json)` | `{wav_path, language?, beam_size?, context_phrases?, context_score?, lid_candidates?}` | `{text, language, detected_language?, detected_prob?, duration_ms, processing_ms, words}` |
| `voicetypr_asr_transcribe_pcm(handle, samples, count, request_json)` | mono f32 PCM + optional JSON | same as `transcribe_wav` |
| `voicetypr_asr_detect_language_wav(handle, request_json)` | `{wav_path, candidates?, exact?}` | `{language, prob, top, processing_ms}` |
| `voicetypr_asr_stream_start(handle, config_json, out_stream)` | optional `{language?, beam_size?, low_cpu?, context_phrases?, context_score?, lid_candidates?}` | `{language, beam_size, low_cpu}` + opaque stream handle |
| `voicetypr_asr_stream_feed(stream, samples_16k, count)` | 16 kHz mono f32 PCM | `{committed, partial, eou, language}` |
| `voicetypr_asr_stream_finish(stream)` | opaque stream handle | `{text, committed, processing_ms, language}` |
| `voicetypr_asr_stream_close(stream)` | opaque stream handle or NULL | — |
| `voicetypr_core_string_free(ptr)` | owned pointer or NULL | — |

`DeterministicInput` / `DeterministicOutcome` JSON is the serde shape defined in
`src-tauri/crates/voicetypr-core/src/deterministic.rs`.

### Streaming with `"auto"`

A missing, blank or `"auto"` `language` picks one language for the whole stream,
with the same rules as batch transcription (`lid_candidates` included; a list
with none of the pack's languages fails with `unsupported_language`). Without
`lid_path`, or with one eligible language, the stream starts in it at once.
Otherwise `stream_start` returns `"language": "auto"` and the stream holds its
audio back until it has 2 s of speech (checked every second, 10 s at most).
Until then feeds return empty text and `"language": null`; then all the audio is
recognized from the start, so no words are lost. `stream_finish` settles the
language of a shorter stream.

## Sync profile

The record shape and rules are defined in
`src-tauri/crates/voicetypr-core/src/sync_profile.rs`. Clients should not
re-implement IDs, validation, the clock or the merge.

`sync_entity_id` inputs (the nested objects are the core serde types):

```json
{ "kind": "custom_word", "word": { "phrase": "Tauri", "language": "en" } }
{ "kind": "replacement_rule", "rule": { "from": "git hub", "to": "GitHub" } }
{ "kind": "snippet", "snippet": { "trigger": "my address", "body": "..." } }
{ "kind": "app_rule", "rule": { "app_name": "chatgpt.com", "preset": "Code" } }
{ "kind": "enabled_pack", "pack_id": "developer" }
{ "kind": "tone_profile", "app_or_domain": "Slack" }
{ "kind": "writing_setting", "field_key": "speech_language" }
```

Validation reasons: `zero_schema_version`, `invalid_kind`, `invalid_entity_id`,
`invalid_device_id`, `wall_clock_out_of_range`, `tombstone_with_payload`,
`missing_payload`, `payload_too_deep`, `payload_too_large`, `forbidden_key`
(and `key_mismatch`, which a batch merge cannot produce).

`sync_merge_batch` output:

- `records`: the merged set, sorted by kind then id, deletions included.
- `applied`: `{kind, id}` keys whose record came from `incoming`.
- `unchanged`: keys present in `incoming` that changed nothing.
- `rejected` / `local_rejected`: `{index, reason}` into `incoming` / `local`.

A rejected local record is not in `records`, and a valid incoming record for the
same key is then listed in `applied`. Do not treat absence as deletion, and
leave your entry for a locally rejected record untouched. A record with the
wrong JSON shape fails the whole call with `invalid_json`.

The key canary checks key names only: build payloads from allow-listed fields,
and never log them.

## Build

From the repository root:

```bash
cargo test --manifest-path tools/voicetypr-mobile-ffi/Cargo.toml
cargo clippy --manifest-path tools/voicetypr-mobile-ffi/Cargo.toml --all-targets -- -D warnings
cargo build --manifest-path tools/voicetypr-mobile-ffi/Cargo.toml --release
```

Host release artifacts land in `tools/voicetypr-mobile-ffi/target/release/`:
`libvoicetypr_mobile_ffi.a`, `libvoicetypr_mobile_ffi.dylib` (macOS),
`.so` (Linux) or `.dll` (Windows).

### iOS XCFramework

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim

cargo build --manifest-path tools/voicetypr-mobile-ffi/Cargo.toml \
  --release --target aarch64-apple-ios
cargo build --manifest-path tools/voicetypr-mobile-ffi/Cargo.toml \
  --release --target aarch64-apple-ios-sim

xcodebuild -create-xcframework \
  -library tools/voicetypr-mobile-ffi/target/aarch64-apple-ios/release/libvoicetypr_mobile_ffi.a \
  -headers tools/voicetypr-mobile-ffi/include \
  -library tools/voicetypr-mobile-ffi/target/aarch64-apple-ios-sim/release/libvoicetypr_mobile_ffi.a \
  -headers tools/voicetypr-mobile-ffi/include \
  -output dist/VoicetyprCore.xcframework
```

Link the resulting static library into the app or keyboard extension target,
then `import VoicetyprCore` in Swift (via the bundled module map) and call
`voicetypr_core_*`. The host app and extension can share one build; no
process-global state is kept by the library.

### Android NDK

```bash
rustup target add aarch64-linux-android

export ANDROID_NDK_HOME=/path/to/android-ndk
export CC_aarch64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android24-clang"
export AR_aarch64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin/llvm-ar"

cargo build --manifest-path tools/voicetypr-mobile-ffi/Cargo.toml \
  --release --target aarch64-linux-android
```

The shared library is
`tools/voicetypr-mobile-ffi/target/aarch64-linux-android/release/libvoicetypr_mobile_ffi.so`
(load with `System.loadLibrary("voicetypr_mobile_ffi")` from JNI). A static
`libvoicetypr_mobile_ffi.a` is emitted beside it for static JNI linking.

## Memory footprint

The library has no global caches, models, background threads or logging.
TinyASR weights are allocated strictly inside caller-owned `VoicetyprAsrHandle`
instances and released completely on `voicetypr_asr_close`. When the iOS
Keyboard Extension links `VoicetyprCore.xcframework` and never calls
`voicetypr_asr_open`, idle memory remains near zero, fitting comfortably inside
the ~48 MB keyboard extension cap. Open `VoicetyprAsrHandle` only in the host
app or Android `:speech` process (~57 MiB idle RSS for a loaded ~38 MiB `.tzf`
pack).
