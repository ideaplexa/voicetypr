# Parakeet CPU Stage 1 — isolated experiment

Dense F32 dots additionally use the existing AVX2 four-F64-lane reduction as the canonical scalar/NEON/AVX2 policy, including positive-zero initial fold, ordered scalar tail and bias before final F32 rounding. This closes a demonstrated ARM/Linux reduction-order discrepancy; it does not change precision, quantization recipe or tile shape. AVX2 implementation is byte-for-byte unchanged. Full Mac200-row acceptance remains a required test, not inferred from primitive parity.

## Selected pinned math correctness policy

`libm-0.2.16-soft-selected-v1` pins exactly F32exp/sin/cos/tanh and F64sin/cos through owned wrappers. Those functions disagreed on equal actual inputs across Linux,Windows and macOS. The35357-input selected-function gate is byte-identical across allthreeplatforms, including signedzero/subnormal/specialcases; independentMPFR256-bit comparison measured max1ULP except tanhf2ULP, not a proof of globalcorrectrounding. The completeMIT/upstreamcopyright notice is `licenses/LICENSE.libm.txt`. Dependency defaultarchfeatures are disabled and force-soft-floats is enabled. NoFMA is reachable in the selectedmathclosure; unrelated staticCRT code is outside that claim.

Log,sqrt and ties-even remain unchanged. The model still rejects nonfinite input; canonical wrapperNaNs do not turn invalid model/PCM into success. ABI load/feed validate nearest-rounding/gradual-underflowFPstate and return typed `FloatingPoint` on unsupportedstate; workerdispatch validates its ownFPstate and fails closed. No process-globalFPmode changes. C callers must not change FPstate while a call is running. CLIrows record `math_policy` separately from frozen model semantics; old numerical/outputbaselines remain versioned evidence, not silently overwritten. Newcrossplatformfullmodel/token/margin equality must be established separately from primitivegolden equality. This is a correctnesschange, not anotheroptimizationround.

This crate runs the existing Rust Parakeet graph and fixed Rust CPU kernels, not ggml, ORT or the app. It accepts only frozen GGUFv3 artifacts produced from NVIDIA Parakeet TDT 0.6B v3 or Moondream Parakeet Ultra (both CC BY 4.0; per-model pins in `src/weights/models.rs`, Ultra pending review). See [PARAKEET.md](PARAKEET.md) for the graph, converter, precision map, hashes, and provenance; its original validation notes predate this integration. No model, PCM or reference text is bundled. Original NVIDIA source revision: `541d1f99c6b0c3cd0b11a95167540bb8edefd82b`; Ultra `73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b`.

## Buffer boundary

`include/vt_speech.h` is the v1 C ABI. The safe Rust `Model`/`Session` wrappers invoke those same six functions; there is no alternative Rust execution path. The library needs no files, mmap, clocks or worker threads. `load` verifies a borrowed complete buffer, decodes the tensors into owned storage, and retains no caller pointer. **Peak during load includes both banks**; this is not a memory-budget pass. An independent session retains its model and carries the caller's generation. Output text is model-decoded UTF-8, not a normalized transcript.

1. `load`: choose F32 or experimental RowQ8 and a frontend explicitly. The ready info reports the dense backend actually selected; scalar, runtime-guarded AVX2/AVX-VNNI and NEON dotprod are possible. Stencils and other non-matmul operations are not implied to use that ISA. No `target-cpu=native` flags are needed.
2. `session`, `feed`: supply mono 16 kHz finite F32 samples, bounded by the selected maximum (320 to 960,000). `end=1` finalizes offline, with full context. Multiple feeds are not streaming recognition. A malformed non-final feed is rejected without appending the bad chunk. Finalization errors are terminal.
3. `result`: `PENDING`, `CANCELLED`, a closed error, or final output. Query sizes, allocate, then call again. A `BUFFER` response copies no partial output. `steps` includes blank decisions, runner-up IDs, raw top-two logit gaps, and actual advances. `tokens` excludes the TDT blank. Result storage is caller-owned; an empty final output is not the pending status.
4. `cancel`: terminal; subsequent result calls never deliver the cancelled generation. The serial lifecycle works on one thread. An external native caller can also cancel during inference; the graph checks between work units, not in each multiply. Don't free a handle concurrently with any call. Overlapping operations that need the same mutable session state may return `BUSY`.
5. `free`: release each owned handle exactly once (or use Rust RAII). C caller responsibilities for pointers, size/version, ownership, concurrency and lifetime are in the header. Invalid foreign pointers and allocator aborts are outside the contract.

The default build omits host dependencies and timers (`stage_ns` is zero). The pure Rust decoder reads the verified original `tokenizer.model` protobuf with `prost`, treats SentencePiece piece kinds as declared, and never applies transcript cleanup. Special-looking user-defined pieces are literal in this model, not automatically control tokens. `tests/tokenizer-oracle.py` compares all vocabulary entries and edge sequences against the official pinned SentencePiece library; generated models cover control/byte fallback the original doesn't enable. The Python / original C++ implementation is **only** an oracle.

## Profile-led optimization round

Loaded float/Q8 tensors are owned by validated immutable wrappers: private storage, no mutable dereference, no unchecked constructor. The graph's dense calls still check input/output shapes, activation values, bias and output finiteness, but do not rescan immutable weights on every predictor step. The general public kernel functions still validate arbitrary caller weights. Q/K/V reuse one exact activation quantization. AVX2 quantization performs F64 division and explicit ties-to-even rounding, retaining the scalar scale/subnormal rule and scalar fallback; it does not change the Q8 recipe.

Attention transposes K and positional projections into per-call scratch, accumulates each score in the original dimension order and mixes values in the original source-frame order while working across contiguous output dimensions. Softmax writes into reusable caller storage with the original compensated sum. Subsampling's existing 256-output conv0/pointwise cases transpose their small weight arrays into tap/channel-major scratch and retain each output's scalar bias-first accumulation order; this is not a new GEMM shape or widened-convolution substitution. Packing is at most65,536 floats (256KiB) for the specialized shapes. Other convolutions retain the existing path. Attention scratch is bounded by the existing60-second input limit (no unbounded cache).

The dense F64 product/accumulation/bias safety fix remains unchanged. This round does not promise to optimize that compute path, change LayerNorm, add a worker pool, alter quantization placement, or meet a laptop speed target. Kernel performance statements in the earlier module documents predate this round.

## Reproduce the public evaluation

```sh
cargo +1.91.1 build --locked --release --features host
target/release/rust-speech-cpu "$Q8_GGUF" rowq8 ggml-pinned "$PUBLIC_MANIFEST" "$NEW_Q8_JSONL"
target/release/rust-speech-cpu "$F32_GGUF" f32 ggml-pinned "$PUBLIC_MANIFEST" "$NEW_F32_JSONL"
node tests/compare-public.mjs "$PINNED_SCORE_MJS" "$PARITY_CLIPS_JSONL" "$NEW_F32_JSONL" "$NEW_Q8_JSONL" "$NEW_DELTAS_JSONL" "$NEW_SCORE_JSON"
```

The manifest comes from the approved **Google Research FLEURS** test split (`google/fleurs@70bb2e84b976b7e960aa89f1c648e09c59f894dd`, CC BY 4.0). Use the 100 fixed clips and frozen references. Do not use it for tuning, calibration or recipe selection. No Corti recordings are inputs to this experiment. The reference `clips.jsonl` and scorer blob `d0a458a99f5dcd55bfcc8f7f04dc9a44ebac572f` pin the Mac Stage-0 comparison (130 errors / 2,273 reference words).

Explicit language regression: `fleurs/es_419/9263390265082400411.wav` must remain Spanish in **both** precisions. The comparison pins its PCM identity, requires the frozen scorer's Spanish detection/no wrong-language flag, and requires zero raw word errors over its 51 reference words. It fails closed if the clip is missing; neither transcript nor reference is logged. Preserve this guard for subsequent kernel changes. Future accuracy reports require both the existing raw score and a separately pinned number-word-normalized score; that second scorer is pending parent delivery, not permission to invent normalization here.

CLI arguments are exactly `MODEL (f32|rowq8) (ggml-pinned|nemo240) MANIFEST NEW_OUTPUT`. Both comparisons use **the same** `ggml-pinned` policy; `nemo240` is for the independent original-maker protocol. The CLI does not tune the graph, select policies automatically, clean text or accept a thread-count flag. A private host adapter loads file buffers and profiles frontend, encoder and decoder separately, one native inference thread. Hashes are recomputed from the actual data: model SHA-256 over file bytes; PCM SHA-256 over `pcm-f32le-16000-mono-v1\0` followed by actual decoded little-endian F32 samples. The output is `create_new` (0600 on Unix; protected owner-rights DACL and persistent-ACL volume check on Windows). It can contain partial rows after a failing run; a passing comparison requires all 100 unique IDs from each precision. No content/path diagnostics go to the console.

Each private JSONL row includes IDs, model and PCM hashes, policy, backend, generation, token IDs, exact text, every TDT decision and its margins, raw stage nanoseconds, read/hash, load, inference and per-clip wall times. The progress stream is numeric only: completed rows, inference ns, frontend ns, encoder ns, decoder ns. The comparison writes a private per-clip ledger with first differing emitted token and first differing TDT decision (including both margins), and a word-count-weighted summary from the pinned scorer. Both inputs retain the complete decision trace.

## Provisional affine-U8 CPU benchmark

With `affine-bench`, set `VT_BENCH_MATH=reference` (the default) or `VT_BENCH_MATH=fast`. Reference keeps the pinned arithmetic. Fast requires AVX2 and FMA and uses packed F32 dense projections, vectorized relative attention, and approximate vector activations, softmax and F32 layer norm. Fast is the proposed shipping policy, not the default while performance, quality and hardware gates are open. This selection does not change the v1 C ABI or the frontend policy.

For a matched layer-17 quality run, also set `VT_BENCH_LAYER17_F32` to the verified original F32 GGUF. Both modes then use the nine original F32 projections at zero-based layer 17, affine only in the rest of the encoder, and original signed Q8 for the joint. The fixture and fallback don't change a model artifact on disk.

Build with `cargo build --release --locked --features affine-bench`. Set `VT_AFFINE_BENCH_WEIGHTS` to the verified scratch affine fixture, then use the normal `rowq8 ggml-pinned` CLI and `--threads 1`, `4`, or `8`. Without the feature and fixture, the two frozen model paths are unchanged. The base GGUF and the 219-tensor fixture are verified separately. Affine benchmark rows also record the fixture digest, its separate read/verify/pack time, and the affine kernel actually used; `backend` still describes the base model. The model and its workers retain the fixture. This is a measurement adapter, not an accepted model format or an app integration.

The widened affine quantizer/epilogue follow the MOI-1519 U8/widened replay; pointwise, Conv and LSTM still use their original F32 weights. Weight panels interleave neighboring K pairs for sixteen output channels. Activations store each pair across up to six rows. AVX2 widens the operands before `vpmaddwd`; directly summing full-range inputs with `vpmaddubsw` can saturate a pair. The vector epilogue computes four independent outputs at a time in the original F64 order, without FMA. K is bounded to 4,096 and affine corrections fit signed 32 bits. Workers share quantized input, with ranges bounded by row panels, and return disjoint row ranges. No VNNI/AVX-512, changes to floating reduction order, or dependencies. The scalar route uses the same packing and corrections. Architectural comparisons: [ORT MLAS QGEMM](https://github.com/microsoft/onnxruntime/blob/v1.28.0/onnxruntime/core/mlas/lib/qgemm.cpp) and [tstt dispatch](https://github.com/spelabs-ai/tstt/blob/80bf37cd3f38eb57f4d6ce142cf9ebc86f6988e4/src/dispatch.c); no source copied.

## Checks

### Host worker executor (round2, pending cross-thread corpus acceptance)

The host build accepts trailing `--threads 1|2|4|8`, defaults to1, and records the selected count.1 has no worker pool.2/4/8 create that many fixed model-owned workers once; each has a bounded single-job queue and a fixed partition index, with no work stealing. Dense encoder output rows are partitioned only at existing2-row tile boundaries, so no sum is split and the SIMD lane/reduction order is independent of count. Single-row predictor/joint calls remain serial. The submitting thread waits rather than becoming an extra compute worker. This is a minimal dense-stage executor, not a fully parallel frontend/attention/decoder.

Jobs retain immutable weights by shared ownership and bounded per-operator activation/output buffers, with no borrowed-pointer lifetime erasure. Concurrent sessions sharing a model serialize submissions through its pool lock. Worker outcomes are collected in partition order; operator errors retain their kernel classification, worker failure is closed `State`, and partial rows never become a final transcript. Cancellation is observed by the existing graph between bounded operators/layers; an in-flight dense dispatch drains before its retained data can be released. The last session/model release shuts queues and joins every worker. No worker survives its model. Feature-off builds compile no executor and reject requests above1.

The existing load ABI accepts size/version1 options as serial. Size/version2 options extend the v1 prefix with `threads`; `include/vt_speech.h` documents that explicit extension. The safe Rust wrapper uses the same load call with v2 options. No pool changes require a model/quantization recipe change. Accepted round1 artifacts remain separate and unchanged.

Failed submission drains every already-queued job before returning. An actual lost worker is not restarted; its pool consistently returns a worker error and must be released. A caught panic's payload is dropped inside a second catch boundary; if that destructor itself panics, the secondary panic payload is deliberately leaked rather than letting it kill the worker or trigger a double panic. This exceptional bounded-per-panic leak trades memory for unwind containment and is not a successful inference outcome. `set_threads(1)` releases and joins the old pool rather than silently retaining parallel execution. Tests exercise the actual graph linear dispatch (including odd/tail row counts), not only the partition arithmetic.

```sh
cargo +1.91.1 test --release --features host --lib --locked
cargo +1.91.1 build --release --lib --locked --no-default-features --target wasm32-unknown-unknown
cc -std=c11 -Wall -Wextra -Werror -Iinclude tests/abi_gate.c -Ltarget/release \
  -Wl,-rpath,"$PWD/target/release" -lrust_speech_cpu -o "$PRIVATE_DIR/abi-gate"
"$PRIVATE_DIR/abi-gate" "$Q8_GGUF"
# In a venv with sentencepiece==0.2.1 and protobuf==5.29.5:
RUSTUP_TOOLCHAIN=1.91.1 python tests/tokenizer-oracle.py "$ORIGINAL_TOKENIZER_MODEL"
python tests/tokenizer-oracle.py "$ORIGINAL_TOKENIZER_MODEL" --results "$NEW_F32_JSONL" "$NEW_Q8_JSONL"
```

Compilation for wasm32 and an empty-import module do not prove either artifact fits in a browser. In particular the F32 artifact exceeds a wasm32 Rust slice's `isize::MAX` bound; this buffer interface rejects that load there. Windows cross-checks do not establish DACL or runtime behavior on the laptop. Single-thread cloud timings do not establish performance against the matched eight-thread ORT control.
