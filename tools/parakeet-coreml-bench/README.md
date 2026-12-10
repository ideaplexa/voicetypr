# parakeet-coreml-bench: Core ML (Neural Engine) Parakeet V3 encoder arm

A research arm, not part of the app. The Parakeet TDT 0.6B v3 encoder is exported by us from
NVIDIA's `.nemo` with coremltools into static buckets. It is loaded in-process through a thin
Swift `@_cdecl` shim with `MLComputeUnits.cpuAndNeuralEngine` and wrapped by the product
frontend and TDT decoder from `tools/rust-speech-cpu` (feature `arm-bench`). The harness pairs it
against the own CPU path and the shipped FluidAudio sidecar (`sidecar/parakeet-swift`, run as a
separate binary) with the speech-bench schedule, calibration bracket and rows format, so
`tools/speech-bench/score.py` scores its rows.

Nothing printed or written contains audio, text, references, clip ids or paths. Only counts,
timings and digests leave the machine.

## Provenance and licences

| Artefact | Maker | Licence | Use |
| --- | --- | --- | --- |
| `nvidia/parakeet-tdt-0.6b-v3` `.nemo`, HF commit `541d1f99c6b0c3cd0b11a95167540bb8edefd82b`, SHA-256 `3cbdc858…d10d` | NVIDIA | CC-BY-4.0 | weights, exported by us |
| coremltools 9.0 | Apple | BSD-3-Clause | conversion, palettization |
| PyTorch 2.15 (CPU) | PyTorch Foundation | BSD-3-Clause | tracing |
| NeMo 3.0.0 | NVIDIA | Apache-2.0 | model modules at export time |
| Core ML, Accelerate, CoreVideo | Apple | system frameworks | runtime (public API only) |

No code, model or exported package from any dictation app is used. FluidAudio is only the
shipped sidecar the arm is compared against.

## Export (`export_buckets.py`)

Buckets are 4 s, 10 s and 15 s, plus a 30 s overflow bucket. The incumbent chunker
(`src-tauri/src/parakeet/onnx/chunking.rs`) passes chunks of up to 30 s, and re-chunking would
change the text against the CPU arm. Every bucket is a function `enc_<s>s` of one multifunction
package per variant:

- `fp16`: FP16 control.
- `pgc4`: 4-bit palettization, `granularity='per_grouped_channel'`, `group_size=16`, k-means.
  K-means runs with `random_state=0` and is memoised across buckets, so the shared weights
  palettize once and deduplicate in the package.

Inputs are `mel` float16 [1, T, 128], the product frontend's frame-major log-mel zero-padded
past L0, and `stage_lengths` float16 [4] = [L0, L1, L2, L3] with `L(k+1) = ceil(Lk/2)`. The
output is `encoder` float16 [1, T/8, 1024]. Rows below L3 equal the unpadded encoder; rows at or
past L3 are undefined, and the decoder never reads them.

Padding is masked exactly as NeMo 3 does. Every subsampling conv input is zeroed past its stage
length (NeMo's `MaskedConvSequential`). Attention keys past L3 get an additive -1e4 bias. The conv
module is zeroed past L3 before its depthwise conv. The masks come from float arithmetic
(`clip(L - arange, 0, 1)`), so the graph has no integer or boolean ops. `--check-mel` proves the
equivalence in PyTorch on real clips: padded bucket vs NeMo's own unpadded encoder.

## Shim (`shim/CoreMLShim.swift`)

```sh
swiftc -O -emit-library -module-name VTCoreMLShim shim/CoreMLShim.swift -o <dir>/libvtcoreml.dylib
```

The shim exposes `vt_coreml_compile`, `vt_coreml_load`, `vt_coreml_encode`, `vt_coreml_free` and
`vt_coreml_plan` (MLComputePlan audit). Inputs and outputs are IOSurface-backed float16
`MLMultiArray`s, bound once per bucket, with output backings, so prediction copies nothing; f32
to f16 conversion uses vImage. The harness `dlopen`s the dylib only after its SHA-256 matches.

## Harness subcommands (macOS)

All inputs are pinned: the W8 pack by its compiled-in SHA-256, the shim, sidecar and parity files
by SHA-256, and compiled models by `--<model>-tree-sha256` (SHA-256 over sorted path and file
digests).

- `calibrate`: the speech-bench calibration baseline (same workload and schema).
- `compile`: `.mlpackage` to `.mlmodelc`.
- `audit` (`coreml_ane_op_placement_audit`): MLComputePlan per bucket, op counts by preferred
  device and estimated-cost share.
- `cold`: in a fresh process, a fresh compile of the package, the first load (Neural Engine
  compile), first predictions and a warm reload, for one bucket.
- `parity` (`coreml_fp16_encoder_parity`): on public parity clips, Core ML vs PyTorch FP32 encoder
  cosine, and whether the TDT transcripts are identical (compared by hash).
- `teardown` (`coreml_clean_teardown_no_leak`): load, run 20 clips, free; the exit code is checked
  by the shell.
- `quality`: untimed word errors of every arm vs truth and vs the Core ML FP16 reference.
- `rss`: one arm alone over the corpus, giving peak RSS and load time.
- `run`: paired, interleaved timing (`--own` candidate, `--opponent` in the `ort` slot), rows for
  `score.py --development-retry` and `summarize.py` (per-bucket p50/p95).

The bucket contract unit test is `cargo test coreml_bucket_selection_and_padding_contract`.
