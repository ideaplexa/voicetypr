# Owned compact Parakeet CPU runtime

This standalone crate contains the inference source ported from Voicetypr’s `d8aea40e3fd43aaa7af5a6da10cc097396b96a7f` benchmark. It includes no model weights, conversion pipeline, benchmark executable or research recordings. The application owns admission and fallback; the only model loader is the explicit Rust `Model::load_compact_w7` API.

The loader accepts the pinned NVIDIA Parakeet TDT 0.6B v3 compact W7 artifact (`VCW7PK01`) by SHA-256. The underlying [NVIDIA model](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) is CC BY 4.0; the crate does not redistribute it. Compact decoding, AVX2/FMA FAST F32, signed RowQ8 joint projections, and W7 K4 are kept as separate format and math code. There are no environment switches. `Model::require_cpu` lets a caller reject unsupported hardware before file I/O, and `Model::load_compact_w7_cancelable` checks cancellation between large hash chunks and tensor records.

Input is mono 16 kHz PCM. `CompactOutput::timestamps` contains one signed encoder-frame index per emitted token. `words` contains UTF-8 byte ranges into `text` aligned to the corresponding tokens and their actual TDT advances. A zero advance can produce a zero-length time span; `ENCODER_FRAME_SECONDS` converts frames to seconds. `stage_ns` is frontend, encoder and decoder time in that order. The cancellation callback must be thread-safe and may be checked from multiple workers.

The per-model worker pool uses at most eight dedicated threads. On Windows it pins only when topology and allowed CPUs can be verified; otherwise workers are unpinned and bounded. Pool drop joins every worker and does not change affinity on any surviving thread. The `test-fixtures` feature is for integration tests only.

The owned source uses the repository [license](../../LICENSE). Third-party notices are in [licenses](licenses/).
