# Original NVIDIA Parakeet V3 CPU graph — experimental

This is our Rust implementation, not a ggml/ONNX adapter. It consumes a checked,
model-specific GGUFv3 byte buffer and uses the supplied Rust frontend, dense and
convolution primitives. No filesystem, mmap, worker pool, native inference
library or threads are required by `Model`/`Session`. The Python converter and
oracle are offline adapters, not inference dependencies.

**Not production-validated:** no approved real-speech corpus was supplied.
Neither original-maker numerical parity, word accuracy, quantized-word accuracy
nor a speed advantage is claimed. RowQ8 is an explicit experimental option,
not the default recommendation.

## Source contract

| Item | Immutable identity |
|---|---|
| Maker/model | NVIDIA `nvidia/parakeet-tdt-0.6b-v3` |
| HF revision | `541d1f99c6b0c3cd0b11a95167540bb8edefd82b` |
| Original archive size | 2,509,332,480 bytes |
| Original archive SHA-256 | `3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d` |
| Original checkpoint SHA-256 | `381d1cdc01457395bf9ca4f64a91bbe6d042b6fccd4d9aa88a52d15d63966d99` |
| Weight licence | CC-BY-4.0, commercial use permitted; credit NVIDIA, link licence and identify modifications |
| Saved archive `nemo_version` | `2.3.0rc5` |
| Declared oracle | NVIDIA NeMo **v2.4.0**, commit `2381f42f6979449b5b99538f8f80135831009b51` |
| Separate ggml reference | whisper.cpp `45acbbae461c975622bdb6093176b6ddabd1b9ff` |

### Second source: Parakeet Ultra

`--source parakeet-ultra` selects Moondream (M87 Labs) `moondream/parakeet-ultra`
at revision `73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b` (CC-BY-4.0), a
post-training of the V3 model above with the same architecture and tokenizer.
Its input is NVIDIA's V3 archive with only `model_weights.ckpt` replaced
(Ultra's six unused `vad_head` tensors dropped, V3's featurizer kept):
2,509,322,240 bytes, SHA-256
`4367fbaefd6d2fb0569540dc57e643e4318ec9f26a488bd383e5e6df0aa0b0e2`, checkpoint
member 2,508,636,053 bytes. The other four members are V3's, so
`METADATA_HASHES` is unchanged.

That archive is not published; it is built from two published files:

| Input | Revision | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| `nvidia/parakeet-tdt-0.6b-v3` `parakeet-tdt-0.6b-v3.nemo` | `541d1f99c6b0c3cd0b11a95167540bb8edefd82b` | 2,509,332,480 | `3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d` |
| `moondream/parakeet-ultra` `model.safetensors` | `73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b` | 1,255,353,386 | `c9608f36d0ab956c14bfcc525479b0746b3b42a56f6949ec85c14eb7466717dc` |

The recipe of record is `ultra-archive/build_swap.py` (SHA-256 `01c83d49…35a1`),
run with torch `2.15.0+cpu`; `ultra-archive/manifest.json` is its output
manifest. It renames the 723 ASR tensors to V3's keys, casts each to V3's
dtype, keeps V3's key order and `preprocessor.*` tensors, and copies every
other archive member byte for byte. Its paths are fixed at the top of the
script and it cross-checks the mapping against VOIC-40's
`ultra-mapping.json`; edit both to rerun it. `parakeet.source.txt` names Ultra, its revision
and archive, and V3 `@541d1f99` as its base. Each source has its own complete
pin set in `convert_nvidia.py`, the table/pack tools and
`src/weights/models.rs`; the runtime selects the pin set by artifact hash and
checks the embedded `source.txt` against it. Ultra artifact pins are marked
pending review.

The pinned model card lists NeMo 2.4. The archive records 2.3.0rc5, for which
no public tag was found. **The chosen NeMo 2.4 oracle is not asserted to be the
exact training/export source revision.** Source inspected: NVIDIA's pinned
model archive/card and NeMo source. No competitor code or models were read,
installed or used. No ggml graph implementation was copied.

The archive has exactly four original metadata files plus
`model_weights.ckpt`. There are 725 state-dict entries: 701 F32 tensors and
24 I64 batch counters. The loader checks the complete original-name/dimension
manifest, not just the tensors a current execution happens to touch.

### Semantic modes

The mode is supplied explicitly through `Options.frontend`.

* **NeMo240 eval:** FFT512, hop160, original symmetric Hann400 and original
  128-bin Slaney filterbank, preemphasis0.97 before reflection, centered
  **reflect padding**, `floor(samples/160)+1` valid/normalization frames,
  power spectrum, additive log guard `2^-24`, per-bin sample standard
  deviation with `1e-5` **outside** the square root. NeMo2.4 dithers only
  during training: eval does not dither. The frontend owner's explicit
  `Nemo240` mode is now integrated.
* **NemoMasked:** the supplied newer-NeMo-style zero-padding/floor-count
  compatibility mode, not a substitute for the declared NeMo2.4 oracle.
* **GgmlPinned:** the supplied zero-padding frontend with the extra valid
  STFT frame but floor-count normalization. This is a reference-token
  compatibility mode, never called NVIDIA parity.

The graph keeps valid lengths separate from storage length. Its internals use
time-major `[time, channels]` tensors:

1. FastConformer `dw_striding`: initial biased3×3 stride2 convolution,
   ReLU, two biased depthwise3×3 stride2 + pointwise1×1 + ReLU stages.
   Symmetric padding1; lengths are `ceil(valid/8)`. Original PyTorch
   `[channel, frequency]` flattening is restored before the4096→1024 projection.
2. 24 pre-norm Conformer layers, width1024, 8 heads×128, two4096-wide
   SiLU FFNs with half residuals, LN epsilon1e-5.
3. Relative sinusoidal positions descend from `T-1` to `-(T-1)`, sin/cos
   interleaved, base10000. The shifted positional index for query`q`,
   key`k` is `T-1-q+k`. Both query and key padding are masked. Padded
   queries produce zero attention context, not uniform attention.
4. Convolution: LN, pointwise1024→2048, channel GLU, zero padded time
   positions **before** depthwise9/pad4, frozen BatchNorm epsilon1e-5,
   SiLU, pointwise1024→1024, residual. Then FFN2 and final LN.
5. Predictor: original8193×640 embedding, two640-wide LSTM layers with
   PyTorch **input/forget/candidate/output** gate order and separate input
   and recurrent biases. Initial predictor consumes the actual blank8192
   embedding with zero hidden/cell state, matching greedy_batch.
6. Joint: biased encoder1024→640 and predictor640→640, sum, ReLU,
   biased640→8198. Token logits0..8192 include blank; the remaining5
   logits independently choose duration0..4. Raw winning margins are
   exported; a shared log-softmax offset does not change the mathematical
   winners/margins. Original CPU NeMo also applies global log-softmax by
   default; the oracle exports both that output and raw joint-net logits.
7. **NeMo2.4 greedy_batch label-looping semantics**, not its distinct
   `GreedyTDTInfer` implementation: a blank preserves the predictor and
   forces duration0 to1; nonblank consumes its token in the predictor.
   Ten nonblank tokens at the same current timestamp force a one-frame
   advance only when predicted duration is zero. A positive duration on
   the tenth token does **not** gain an extra frame. First index wins ties.

## API for parent-owned lifecycle integration

```text
Model::load(bytes, Options { precision, backend, frontend, max_samples, max_weight_bytes })
Model::metadata("tokenizer.model" | "vocab.txt" | ...)
Session::new(Arc<Model>)
Session::feed(&[f32])                # mono16k; finite; bounded
Session::finish(&cancel_predicate)  # complete full-context inference
Session::result()
Session::cancel()
drop(session); drop(model)
```

`finish` consumes accumulated audio and clears its sample buffer on success
or failure. Sessions are terminal after finish/failure/cancel; create another
session for another utterance. There is no fake streaming encoder: `feed`
only buffers until full-context inference. External concurrent cancellation
belongs to the parent wrapper; the predicate is observed before inference,
between encoder layers, at each attention query, and every greedy step.
It cannot interrupt a primitive's current dense/FFT/convolution call.

Results contain token IDs, frame timestamps, predicted durations, and every
joint decision (including blanks), runner-up IDs, raw winning margins,
actual frame advance and symbol-limit forcing. No text/audio is logged.
The immutable original SentencePiece model and vocab are available for the
parent-owned text adapter; this module does not invent a tokenizer.
Public C ABI/free/result ownership and frontend integration are parent-owned.

`Model::subsample`, `encoder_layer`, `predict`, `joint`, `encode`, and
`position_encoding` expose narrow comparison points. Original weights remain
immutable. Static convolution stencils are packed once by the converter,
not repacked at load or inference; dense matrices use their original
row-major order directly. F32 loading temporarily requires
the caller's buffer plus the owned weights, approximately5GB combined;
release the input buffer after successful load if not needed.
`max_weight_bytes` bounds owned tensor storage
before allocating weights; it is not a whole-process RSS promise. The caller's
input buffer, bounded metadata/directory, activations and allocator overhead
must be budgeted separately.

## Experimental GGUF family schema v1

This follows standard **GGUFv3**, with a model-specific schema:
`general.architecture="voicetypr-parakeet-tdt"`,
`parakeet.schema_version=1`, `general.alignment=32`.
There is no generic model importer or public format-stability promise.
Integers and F32 values are little-endian. The earlier approved private
format was superseded by the Captain's section7 SDK ruling; it is retained
only as scratch numerical evidence, not an accepted input to this loader.

* Standard GGUF24-byte header, metadata key/value records and tensor
  directory. Tensors use original names, with GGUF dimension order reversed
  from the documented storage shape. Dense weights retain original shape;
  ordinary2D convolution stencils are `[out,kernel_time,kernel_freq,in]`,
  depthwise2D `[kernel_time,kernel_freq,channel]`, and depthwise1D
  `[kernel_time,channel]`. These static bit-preserving permutations happen
  in conversion only. The sidecar records both original and storage shapes.
  Scalar I64 counters have physical
  GGUF shape[1]; the model-specific manifest restores their original rank0.
* Exactly13 metadata keys. The three standard/schema keys above are joined
  by `parakeet.semantic_contract`, `parakeet.payload_sha256`, seven
  byte-array fields and `parakeet.tensor_hashes`. Original
  `parakeet.model_config.yaml`, `parakeet.tokenizer.model`,
  `parakeet.tokenizer.vocab`, `parakeet.vocab.txt` remain byte-for-byte,
  checked against pinned digests. `parakeet.source.txt` pins
  maker/revision/archive/licence/oracle. `parakeet.precision.txt` names the
  recipe; `parakeet.converter.sha256` identifies converter source.
* The fixed semantic contract records supported exact frontend modes,
  mono16k, full-context/no-chunking policy, initial blank/prompt8192,
  durations0..4, greedy_batch/symbol cap10, precision and activation maps,
  no tied aliases and no calibration. Runtime chooses frontend and
  precision explicitly; unsupported contracts are rejected.
* `parakeet.tensor_hashes` is a GGUF UINT8 array containing count:u32,
  then `(ASCII name_length:u16, name, SHA256[32])` for every physical tensor.
  `parakeet.payload_sha256` hashes the entire aligned tensor payload.
* Directory entries must have consecutive32-byte-aligned offsets and zero
  padding. Metadata≤4MiB, directory≤1MiB, rank1..4, names≤128 bytes,
  physical tensors725..944. Every expected original tensor or exact
  RowQ8 pair is checked **before tensor allocations**. Missing/extra or
  duplicate tensors, wrong dimensions/types, overlap, truncation,
  trailing bytes, bad hashes and nonfinite values are rejected.
* Original F32 uses GGML type0; I64 uses27. An experimental RowQ8 matrix
  is represented by **two explicit tensors**:
  `<original_name>.rowq8_values` (GGML I8/type24, original matrix shape),
  `<original_name>.rowq8_scales` (F32/type0, one positive scale per row).
  These are **not GGML blockQ8_0**. Values lie in[-127,127]. Row scale is
  `max(abs(row))/127`, floored at the smallest positive F32; zero row
  uses scale1. Division uses F64 and rounding is ties-to-even.
* Quantized shapes are original rank2 dense FFN/attention/joint weights
  only. Subsampling, convolution, LSTM, embedding, normalization, biases
  and frontend stay F32. Inference quantizes each activation row using
  the supplied kernel and performs integer dot products. This is
  **weights-and-activations Q8**, not float-activation weight-only Q8.

SHA-256 here provides corruption/integrity detection, not an authenticated
signature. The converter authenticates the input against the externally
pinned original archive hash. A malicious party capable of replacing a
derived artifact and all its hashes cannot be detected by self-hashes alone.

### Conversion

Use a separate CPU-only Python environment with Torch, NumPy, PyYAML and
SentencePiece as needed by the inspection/oracle adapters. The converter
itself only needs Torch and NumPy.

```sh
python convert_nvidia.py ORIGINAL.nemo OUTPUT.gguf --precision f32
python convert_nvidia.py ORIGINAL.nemo EXPERIMENTAL.gguf --precision rowq8
# Parakeet Ultra: add --source parakeet-ultra (default parakeet-v3)
```

The GGUF embeds this converter's own SHA-256, so the V3 F32/RowQ8 pins below
are reproduced by the converter at commit `d8aea40` (`converter.sha256`
`797c0af8…`). Later converter revisions emit the same tensor payload with a
different `converter.sha256` value.

The converter refuses an existing output, validates the exact archive hash
and size, rejects tar links/traversal/duplicate/unexpected members, loads
Torch with `weights_only=True`, `map_location="cpu"` and bounded disk mmap,
and checks the full tensor manifest. It keeps at least10GiB disk reserve.
Only the converter uses files/mmap. The output's `.json` sidecar records
converter hash, dependency versions, artifact hash and per-tensor hashes.
Temporary extraction/payload files are removed after conversion.

For the separate weight-only uniform W7 MSE benchmark table, see
[`convert_nvidia/MSE_TABLES.md`](convert_nvidia/MSE_TABLES.md). That recipe pins
the original F32 input and exact output bytes; it does not change this graph
or the app.

## Maker oracle and numerical checks

The reproducible independent Torch-functional graph check is:

```sh
python convert_nvidia/numerical_regression.py \
  --checkpoint VERIFIED_EXTRACTED_MODEL_WEIGHTS.ckpt \
  --artifact OUTPUT.gguf --output NEW_PRIVATE_CHECK_DIRECTORY
```

It checks the original checkpoint SHA-256, compiles the standalone
`convert_nvidia/regression.rs` adapter without editing the root crate,
executes our full graph, and compares51 intermediate tensors against
independently expressed Torch functional math. `--precision rowq8`
reports drift and token/duration winning-margin disagreements rather than
pretending the F32 tolerance proves quantized words. These deterministic
features are numerical fixtures, not speech or accuracy data.

`convert_nvidia/oracle_nemo240.py` is a separate, original-maker harness.
It requires a clean NVIDIA NeMo checkout at the pinned v2.4.0 revision
and its CPU-only Python dependencies. It validates the original archive
before calling **NeMo's own** `restore_from`, preprocessor, encoder,
predictor/joint and `GreedyBatchedTDTLabelLoopingComputer.torch_impl`.
No Rust math is reused in that oracle.

```sh
python convert_nvidia/oracle_nemo240.py \
  --nemo-checkout PINNED_NEMO --original-nemo ORIGINAL.nemo \
  --output NEW_PRIVATE_FIXTURE_DIRECTORY
```

Without `--pcm-f32le`, it uses a deterministic analytic signal solely for
numerical tests, **never** to judge speech accuracy. Explicit input is
bounded to30seconds and is written into the private fixture directory:
only approved data may be supplied. Fixtures contain original mel,
subsampling/all24 layer outputs, lengths, four predictor states/joint
outputs, greedy output IDs/timestamps/durations, and per-step raw logits.
The manifest records source/tool versions and tensor hashes. Inputs and
outputs are not printed. Full NeMo oracle execution remains unverified
until its dependency environment and comparison are run by integration.

Checks actually run on Linux cloud, 8December2026:

* Initial isolated std-only Rust harness:46 tests passed, comprising40 supplied
  primitive tests and6 graph/format tests (relative shift against literal
  pad/reshape, TDT duration/blank/symbol-cap behavior, margin ties,
  exact725-shape/quantization scope, malformed headers, NIST SHA-256 vectors).
* Original F32 artifact loaded and executed: subsampling, all24 layers,
  four LSTM/joint steps, greedy decode on a padded17-frame deterministic
  mel input with valid length16.
* Final GGUF migration: seven graph/format tests passed; exact RowQ8 pairs
  reject missing/wrong-axis scales and ambiguous extra F32 copies.
  Independent `gguf`0.19.0 reader accepted both standard GGUF files:
  725 physical F32/I64 tensors and944 physical F32/I8/I64 tensors.
  Five real-artifact rejection cases passed: allocation cap, malformed
  dimension, misaligned offset, payload corruption and truncation.
* Final reusable Torch-functional check ran with Rust1.91.1 and compared51
  intermediates for each precision, including original-weight `Nemo240`
  frontend. F32 max relative-L2 error3.18e-6 (mel); mel max absolute1.26e-5;
  graph-only max relative-L2 error8.88e-7; overall max absolute0.00104.
  The complete F32 graph also passed in explicit single-thread **Scalar**
  mode: graph-only max relative-L2 error1.26e-6, overall max absolute0.00513;
  frontend error unchanged.
  RowQ8 max relative-L2 drift0.0901 and max absolute drift9.788. The four
  deterministic joint probes had no token/duration winner disagreements,
  **which is not evidence of speech accuracy**. These checks are not the
  full original-maker NeMo oracle.
* `wasm32-unknown-unknown` std-only core compilation passed. No native
  adapters were linked. This is compile proof, not browser/device timing.

Converted experimental artifacts (not committed/bundled):

| Mode | Bytes | SHA-256 |
|---|---:|---|
| Original F32 GGUF | 2,509,144,992 | `3cace5a1c52bbe7316f0ebdc5bdd91261d6f42970a55dc618198d8ea2866269d` |
| Own RowQ8 + dynamic A8 GGUF | 906,320,672 | `c909799d578c3840bf2ec160bde26641a658d912e80ece2f85d6bb25b8b7dd93` |
| Ultra original F32 GGUF (pending review) | 2,509,145,184 | `845f8edafe1a1f7e8bd2837f0366da1a536c8e4dee7f3b4ba73b2693bb030f8c` |
| Ultra own RowQ8 + dynamic A8 GGUF (pending review) | 906,320,864 | `5115e4dd680cc9a1ab40da611215cb07b7e0a4b746b52fa32ae94b71f949f48e` |

Remaining gates: full pinned NeMo oracle,
real-speech F32 words/tokens/margins, real-speech RowQ8 accuracy before
choosing eligible precision, ggml reference comparison, integrated lifecycle
review, CPU profiling/timing, native SIMD portability. No tuning rounds
have been used; no accuracy/speed win is claimed. Follow the accepted profile
order: FFNs first (about50/82GMAC), static packing outside inference, integer
attention last. No new kernel lane is justified if even eliminating it could
not remove23% of application wall time. Windows comparison must match4/6/8
threads and application timing boundaries, target wall/audio≤0.0852; neither
an8-vs4 result nor inference-time against historical0.111 establishes a win.
