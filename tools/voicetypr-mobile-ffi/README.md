# voicetypr-mobile-ffi

Standalone, panic-safe C ABI over `voicetypr-core` for mobile SDKs, iOS
keyboard extensions and Android JNI apps. It wraps the exact offline Rust
writing brain (`deterministic::run_deterministic`, correction learning,
`remote_protocol` Phase 4.5 TLS wire types and the supported-language table)
without Tauri, audio code or any desktop dependency.

The crate lives outside the desktop workspace and depends only on
`voicetypr-core`, `serde` and `serde_json`, so building it never touches
`src-tauri/Cargo.lock`. It builds as `rlib`, `staticlib` and `cdylib`.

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
  `internal_error`, `internal_panic`. Errors never echo transcript text,
  inputs or panic messages.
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
| `voicetypr_core_string_free(ptr)` | owned pointer or NULL | — |

`DeterministicInput` / `DeterministicOutcome` JSON is the serde shape defined in
`src-tauri/crates/voicetypr-core/src/deterministic.rs`.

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

The library has no global caches, models, background threads or logging, and
allocates only per-call JSON buffers that the caller frees. Its linked code
size is a few megabytes after dead-code stripping, with near-zero idle memory,
so it fits comfortably inside the iOS Keyboard Extension's ~48 MB RAM cap.
