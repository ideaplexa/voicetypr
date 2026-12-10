# Vendored parakeet-rs

This folder is parakeet-rs **0.3.8** as published on crates.io. `src-tauri/Cargo.toml`
uses it through `[patch.crates-io]`.

The one change from upstream is in `src/model_tdt.rs` and `src/parakeet_tdt.rs`.
The TDT model owns an `Arc<ort::session::RunOptions>`, the encoder and decoder/joint
runs go through `run_with_options` with it, and `ParakeetTDT::run_options()`
returns it. Another thread can then call `terminate()` to stop a run in progress.
`src/parakeet/onnx/terminate.rs` does this when a take is cancelled or a
speculative final is discarded. Upstream runs with default options, so a
Windows ONNX transcription could not be stopped before it finished.

The examples, tests, scripts and the crate's `Cargo.lock` were left out. The
`[[example]]` and `[[test]]` entries and the empty `[dev-dependencies]` table
were removed from `Cargo.toml` to match.
The licence file is kept unchanged: the crate is `MIT OR Apache-2.0`, used here
under MIT.

Drop this folder and the `[patch.crates-io]` entry once an upstream release
accepts run options. When bumping parakeet-rs before that, re-vendor the new
version and re-apply the `run_options` change.
