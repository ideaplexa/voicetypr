# Dense and Q8 CPU kernels

Independent, std-only Rust 1.91.1 module in `src/kernels/matmul.rs`.
No Cargo/lib integration, model data, threading, packing format, or dependency.

## API and layout

- `Q8Rows { rows, cols, values: Vec<i8>, scales: Vec<f32> }` stores row-major
  signed bytes and one positive finite scale per row.
- `quantize_rows(input, rows, cols) -> Result<Q8Rows, Error>` quantizes each row
  independently. Keep the returned activation object and reuse it for Q/K/V.
  Weight quantization similarly belongs outside repeated inference calls.
- `linear_q8(a, w, bias, out, backend)` computes `[M,K] × [N,K]ᵀ → [M,N]`.
- `linear_f32(input, rows, weights, out_features, in_features, bias, out, backend)`
  uses the same layout. Both APIs overwrite the output; optional bias has N entries.
- `Backend::{Scalar, Auto, Avx2, AvxVnni, NeonDotprod}` and
  `Backend::is_supported()` permit explicit validation of each native path.
  Auto chooses AVX-VNNI, AVX2, NEON dotprod, then scalar, subject to architecture
  and runtime CPU/OS support. Unsupported explicit choices return an error,
  including for an empty operation.
- Closed errors: `Shape`, `NonFinite`, `InvalidScale`, `AccumulationOverflow`,
  `UnsupportedBackend`, `Allocation`.

Lengths must match exactly; dimension products are checked for overflow.
Zero M/N is an empty output, and K=0 produces bias or zero. Empty Q8 rows still
have one scale per row. Input/output buffers need no special alignment.
Public Q8 fields are revalidated on every call, including scale count and sign.
All input floats, scales, and bias must be finite. The prior contents of `out`
are ignored (NaN-filled output is allowed). Invalid input/backend leaves `out`
unchanged. A nonfinite computed output returns `NonFinite`; output may then be
partially written and callers must discard it. There are no logs.

## Quantization and numerical contract

For a nonzero row, the scale is `max(abs(row)) / 127` rounded to f32. If the
rounded scale is subnormal or zero and `127 × scale` falls short of the row
maximum (compared exactly in f64), use the next larger f32. For example, a
maximum of 190 minimum-subnormal units uses scale 2 and byte 95, not scale 1
and a clipped 127. All-zero and empty rows use scale 1 and zero bytes.
Division by the stored scale is performed in f64 and rounded with ties-to-even,
then clamped to [-127,127]. Subnormal scales cover the row maximum; for normal
scales, relative scale rounding is too small to round any magnitude above 127.
Thus reconstruction in f64 is within half the stored scale of each input.
These contracts assume IEEE round-to-nearest-even and gradual underflow (no
flush-to-zero or denormals-are-zero mode). The kernels do not alter the caller's
floating-point environment.

Externally constructed Q8 rows may contain **-128**. All integer dots are exact.
`MAX_Q8_COLS = 65_535` is a conservative admission bound, checked before execution
and by quantization: even the unreduced VNNI unsigned-offset total is bounded
by `255 × 128 × K < 2³¹`. Signed dots, correction terms, lane partial sums,
horizontal sums, and scalar tails are also bounded. Larger K returns
`AccumulationOverflow`, not wrapping arithmetic. Dequantization and bias addition
use f64, with one final f32 rounding, to avoid intermediate scale-product overflow
or underflow. Q8 outputs are bit-identical across supported implementations.

Dense scalar and SIMD kernels widen operands before multiplication: every f32 ×
f32 product is exact in f64. All backends now use the same four-lane F64 order:
lane `i` accumulates indices `i, i+4, ...` up to the largest multiple of four;
reduce left-to-right starting from positive zero, then add remaining tail products
in index order and bias in F64. NEON uses two pairs of F64 lanes; scalar emulates
the same grouping. No fused multiply-add or narrowing before bias. Only the final
result rounds to f32, with `NonFinite` on overflow. The former sequential scalar /
two-lane NEON policy caused model-level cross-ISA drift and is no longer the
contract. Canonical-backend tests require identical bits, including odd K/tile tails.
Existing tests on bounded deterministic
inputs through K=1025 require `abs(actual-reference) <= 1e-4 + 2e-5*abs(reference)`.
That is a test tolerance, not a universal guarantee for ill-conditioned inputs.
Those accuracy tests remain unchanged; full model cross-platform parity is a separate gate.

## Implementation

The outer traversal is N panels of four outputs, then M tiles of two rows.
Every SIMD K step loads a weight vector once per output and reuses it across
the tile's activation rows; activation vectors are reused across four outputs.
It is not M independent GEMV calls. M=1 computes only its live row. M/N/K tails
are bounded slices and scalar K remainders; no padding or overread is required.

- AVX2 Q8 widens signed bytes to signed i16 and uses `vpmaddwd` into i32.
  It never uses saturating `vpmaddubsw` or the sign trick that fails at -128.
- AVX-VNNI changes activation bytes to unsigned with XOR 0x80, uses non-saturating
  `vpdpbusd`, then subtracts `128 × sum(weights)` lane-wise. The correction vector
  is shared across the live M tile, and is computed from the actual weight bytes,
  not trusted metadata. F32 uses the AVX2 implementation on this backend.
- AArch64 dotprod uses `sdot` with signed operands. Rust 1.91.1's dotprod intrinsic
  is unstable, so this single instruction uses inline assembly with vector
  register operands and `pure, nomem, nostack`. Dense math uses NEON intrinsics.
- Functions are individually target-feature gated; dispatch uses Rust's runtime
  detection (including x86 OS-enabled vector state). No global native CPU or ISA
  compiler flags are required. AArch64 without dotprod uses scalar in Auto.

Only quantization allocates; linear calls use fixed-size tile storage. This first
optimization round deliberately omits persistent packing, multithreading, a
baseline-NEON Q8 backend, AVX-512, and a prevalidated-weight object. Validation
rescans dense weights per call; profiling may later justify a separate trusted
immutable weight API.

## Validation performed (cloud, 2026-12-08)

Direct module test commands (from repository root):

```sh
rustc --edition 2021 --test -D warnings tools/rust-speech-cpu/src/kernels/matmul.rs -o /tmp/matmul-debug
/tmp/matmul-debug --nocapture
rustc --edition 2021 --test -O -D warnings tools/rust-speech-cpu/src/kernels/matmul.rs -o /tmp/matmul-release
/tmp/matmul-release --nocapture
qemu-x86_64 -cpu Nehalem /tmp/matmul-release --nocapture
rustc --edition 2021 --test -O -D warnings --target aarch64-unknown-linux-gnu \
  -C linker=aarch64-linux-gnu-gcc tools/rust-speech-cpu/src/kernels/matmul.rs -o /tmp/matmul-arm
qemu-aarch64 -cpu max -L /usr/aarch64-linux-gnu /tmp/matmul-arm --nocapture
qemu-aarch64 -cpu cortex-a53 -L /usr/aarch64-linux-gnu /tmp/matmul-arm --nocapture
```

Rust **1.91.1**, 14/14 tests passed in x86-64 debug and optimized builds, and
14/14 each under QEMU AArch64 `max` and `cortex-a53` and x86-64 `Nehalem`.
The Nehalem run proved the same baseline binary works without AVX/AVX2 and
rejects the explicit x86 SIMD choices. On the AMD EPYC cloud CPU,
Scalar, AVX2 and Auto→AVX2 executed. Under QEMU `max`, Scalar, NEON dotprod
and Auto→NEON dotprod executed. `cortex-a53` proved scalar fallback and explicit
dotprod rejection. AVX-VNNI compiled but **did not execute**: this host advertises
AVX-512 VNNI, not AVX-VNNI, and installed QEMU TCG cannot emulate AVX-VNNI.
Its explicit unsupported-backend rejection executed. No native ARM, Mac, Windows,
speech, or end-to-end model run was performed.

The tests cover dispatch/rejection; quantizer ties, zeros, full-range and
subnormal floats; reconstruction and reuse; Q8 tile/tail parity; extreme signed
bytes up to K=65535; raw integer lanes against an i64 oracle; dense tile/tail
parity; zeros/cancellation/bias; public Q8 validation; dense shape/nonfinite
validation; and empty dimensions/output overflow. Tile matrices use M=1/2/3/7,
N=1/3/4/5/9, and K boundaries around vector lengths plus 640, 1024 and 1025.
Regression cases cover both SIMD cancellation patterns at K=1024 and with a
scalar tail at 1025, bias before final rounding, and subnormal reconstruction
through 4096 minimum-subnormal units, including signed halfway cases.

One before/after timing batch, Rust 1.91.1 `-O`, single-threaded AVX2 cloud
EPYC. Generated bounded matrices, no model data; includes public validation,
excludes quantization (reused Q8). After warmup, eight paired timed blocks
alternated old/new order, ten calls per Q8 block and three per dense block.
Times are median ms/call; ratios are medians of paired new/old times.

| M × K × N | Q8 before → after (ratio) | F32 before → after (ratio) |
|---|---:|---:|
| 64 × 1024 × 1024 | 1.467 → 1.428 (0.98×) | 2.861 → 5.292 (1.83×) |
| 64 × 1024 × 4096 | 6.530 → 6.101 (0.96×) | 12.617 → 22.324 (1.75×) |
| 64 × 4096 × 1024 | 5.011 → 5.028 (0.99×) | 12.852 → 21.858 (1.71×) |

No consistent Q8 slowdown was observed. Widening dense SIMD arithmetic costs
71–83% on these shapes. This is a kernel-only comparison on one cloud core,
not a speech, device, or end-to-end latency measurement.

## Ideas reference and provenance

Read [tstt `docs/ARCHITECTURE.md`](https://github.com/spelabs-ai/tstt/blob/main/docs/ARCHITECTURE.md)
on 2026-12-08 for runtime dispatch, per-row activation reuse, tiled weight reuse,
and integer-dot architecture ideas. No source file from that engine was read,
copied, run, linked, or made a dependency. The code here was independently written.
In particular its AVX2 strategy intentionally differs to support all signed bytes.
No dictation competitor, model weight, recording, or transcript was used.
