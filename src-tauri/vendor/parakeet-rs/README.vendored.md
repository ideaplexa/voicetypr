# Vendored parakeet-rs

This folder is parakeet-rs **0.3.8** as published on crates.io. `src-tauri/Cargo.toml`
uses it through `[patch.crates-io]`.

Local changes are confined to the TDT decoder and its public wrapper.
The TDT model owns an `Arc<ort::session::RunOptions>`, the encoder and decoder/joint
runs go through `run_with_options` with it, and `ParakeetTDT::run_options()`
returns it. Another thread can then call `terminate()` to stop a run in progress.
`src/parakeet/onnx/terminate.rs` does this when a take is cancelled or a
speculative final is discarded. Upstream runs with default options, so a
Windows ONNX transcription could not be stopped before it finished.

Long encodes can also use separate cancellable run options to shrink the
CPU arena after inference. Decoding respects the returned frame count, borrows
joint logits and reuses input storage. `src/tdt_bias.rs` ports the limited
prefix search from `tools/rust-speech-cpu/src/parakeet/biased.rs`. Without a
dictionary the same walk takes only greedy steps. With one it segments the
spellings using `vocab.txt` (fewest pieces, since the export has no scores).

The upstream examples, tests, scripts and the crate's `Cargo.lock` were left out. The
`[[example]]` and `[[test]]` entries and the empty `[dev-dependencies]` table
were removed from `Cargo.toml` to match.
The licence file is kept unchanged: the crate is `MIT OR Apache-2.0`, used here
under MIT.

On a version bump, preserve cancellation, long-run options, valid lengths
and scoped vocabulary until upstream supports them. Run the vendored unit
tests with the app's `cpu,load-dynamic,api-28` features.
