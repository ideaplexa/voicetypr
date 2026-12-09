# CPU convolution, normalization and elementwise kernels

Stage 1, 2026-12-08. `src/kernels/ops.rs` is independently written, std-only
Rust 1.91.1. No engine implementation, dependency, checkpoint, audio or competitor
material was imported. The stage's tstt architecture citation is in the
VOIC-36 report; it is an ideas reference, not a source for these kernels.

## Layout and graph boundary

All slices contain F32 values. No batch dimension, groups, dilation, activation
fusion, implicit causal padding or implicit SAME padding is provided.
Convolutions are **cross-correlations** (kernel indices are not reversed).

| Object | Layout | Flat index |
| --- | --- | --- |
| 2D input/output | `[time, frequency, channel]` | `(t * F + f) * C + c` |
| Regular 2D weights | `[out_channel, kernel_time, kernel_frequency, in_channel]` | `((oc * KT + kt) * KF + kf) * IC + ic` |
| Depthwise 2D weights | `[kernel_time, kernel_frequency, channel]` | `(kt * KF + kf) * C + c` |
| 1D input/output | `[time, channel]` | `t * C + c` |
| Depthwise 1D weights | `[kernel, channel]` | `k * C + c` |
| Bias / norm statistics / affine parameters | `[channel]` | `c` |

Depthwise convolution has multiplier one: each output channel uses only the same
input channel. Padding is zero-valued. `Conv2d.padding` is
`[[time_before, time_after], [frequency_before, frequency_after]]`.
`Conv1d.padding` is `[before, after]`. Output axis length is
`floor((input + before + after - kernel) / stride) + 1`.
All shape sums/products and F32 allocation byte bounds are checked before
indexing. Shapes, kernels, strides and output dimensions must be nonzero;
a kernel larger than the padded input is an error, not a zero-length output.
Huge arithmetic is rejected; fallible output reservation maps to `Allocation`.
Normal OS overcommit/OOM behavior is not a process-memory-budget guarantee.

**TFC flattening is not NeMo TCF flattening.** Contiguous TFC flattening yields
`[time, frequency * channel]`, with channel changing fastest. A checkpoint
projection whose flattened axis is `[channel, frequency]` needs either explicit
activation reordering or a matching permutation of the projection's input
columns. Weight transposition and that choice belong to the loader/graph; these
kernels perform neither silently. Pointwise convolutions should use the dense
linear module; no GEMM implementation is duplicated here.

## Public API

All names below are in `kernels::ops`. `Error` is a closed enum with
`code() -> &'static str`, static-only `Display`, and `std::error::Error`.

```rust
pub struct Shape2d { pub time: usize, pub frequency: usize, pub channels: usize }
impl Shape2d { pub fn elements(self) -> Result<usize, Error>; }

pub struct Conv2d {
    pub kernel: [usize; 2],
    pub stride: [usize; 2],
    pub padding: [[usize; 2]; 2],
}
impl Conv2d {
    pub fn output_shape(self, input: Shape2d, channels: usize) -> Result<Shape2d, Error>;
}

pub struct Conv1d { pub kernel: usize, pub stride: usize, pub padding: [usize; 2] }
impl Conv1d { pub fn output_time(self, time: usize) -> Result<usize, Error>; }

pub fn conv2d(
    input: &[f32], shape: Shape2d, weights: &[f32], bias: Option<&[f32]>,
    out_channels: usize, config: Conv2d,
) -> Result<Vec<f32>, Error>;
pub fn depthwise_conv2d(
    input: &[f32], shape: Shape2d, weights: &[f32], bias: Option<&[f32]>,
    config: Conv2d,
) -> Result<Vec<f32>, Error>;
pub fn depthwise_conv1d(
    input: &[f32], time: usize, channels: usize, weights: &[f32],
    bias: Option<&[f32]>, config: Conv1d,
) -> Result<Vec<f32>, Error>;
// conv2d_scalar, depthwise_conv2d_scalar, depthwise_conv1d_scalar:
// identical signatures to the corresponding functions above.

pub fn layer_norm(
    input: &[f32], channels: usize, gamma: &[f32], beta: &[f32], epsilon: f32,
) -> Result<Vec<f32>, Error>;
pub fn rms_norm(
    input: &[f32], channels: usize, gamma: &[f32], epsilon: f32,
) -> Result<Vec<f32>, Error>;
pub fn batch_norm(
    input: &[f32], channels: usize, gamma: &[f32], beta: &[f32],
    mean: &[f32], variance: &[f32], epsilon: f32,
) -> Result<Vec<f32>, Error>;
pub fn softmax(input: &[f32], channels: usize) -> Result<Vec<f32>, Error>;
pub fn sigmoid(x: f32) -> f32;
pub fn silu(x: f32) -> f32;
pub fn glu(input: &[f32], channels: usize) -> Result<Vec<f32>, Error>;
```

`Shape2d`, `Conv2d`, `Conv1d` and `Error` are `Clone + Copy + Debug + Eq + PartialEq`.
Row operations require nonempty input with length divisible by `channels`.
Softmax's `channels` means the normalized last-axis width, not necessarily
an encoder channel count (attention can use key count).
LayerNorm/RMSNorm operate independently on each contiguous row. Inference
BatchNorm instead broadcasts its supplied frozen channel statistics over all
rows; flattening TFC as `[T * F, C]` works. GLU's `channels` is the **full even
input width**: it splits each row into `a` and `b`, returns `a * sigmoid(b)`,
and halves the row width. It does not split the whole tensor into two halves.
SiLU/sigmoid are scalar primitives suitable for caller-owned in-place loops.

Errors and codes:

| Variant | Static code | Meaning |
| --- | --- | --- |
| `InvalidShape` | `ops_invalid_shape` | Zero/unsupported dimensions, invalid stride/kernel, odd GLU width or incomplete row |
| `ShapeOverflow` | `ops_shape_overflow` | Shape sum/product or allocation byte bound overflow |
| `LengthMismatch` | `ops_length_mismatch` | Input, weight, bias or channel parameter length mismatch |
| `InvalidEpsilon` | `ops_invalid_epsilon` | Nonfinite or nonpositive epsilon |
| `InvalidValue` | `ops_invalid_value` | Invalid norm/GLU input, norm arithmetic overflow, negative variance or invalid softmax logit |
| `AllMasked` | `ops_all_masked` | At least one softmax row contains only negative infinity |
| `Allocation` | `ops_allocation` | Output/scratch reservation failed |

No logs, content, paths or dynamic errors are emitted.

## Numerical contract

- Convolution accumulates ordinary F32 multiplication/addition in
  `kernel_time, kernel_frequency, in_channel` order, bias first. Depthwise uses
  `kernel_time, kernel_frequency` order independently per channel. No explicit
  FMA, quantization or approximate activation is used. Like ordinary IEEE
  arithmetic, nonfinite convolution values/overflow may propagate: finite
  inputs/weights and sensible dynamic range are the graph's responsibility.
  Skipped padded taps never load input/weight values.
- LayerNorm uses two-pass F32 mean and **population** variance
  `sum((x - mean)^2) / C`, not the audio frontend's sample variance.
  Reductions use compensated F32 sums. The first value anchors the mean:
  `offset = sum(x - anchor) / C` and `centered = (x - anchor) - offset`.
  This preserves zero variance/output for constant rows and avoids losing tiny
  variations by rounding the full mean back onto a large anchor.
  Output is `centered * rsqrt(sum(centered²) / C + epsilon) * gamma + beta`.
- RMSNorm uses compensated F32 `sum(x*x) / C`, without centering, and no beta.
  BatchNorm uses the supplied inference mean/variance, with the same affine
  expression as LayerNorm; its reciprocal square root is computed once per
  channel, not once per input element.
- Epsilon stays F32, must be positive and finite, and is added **inside**
  the square root. Tests cover `1e-10` and the smallest positive F32 subnormal
  on this host. No F16/BF16 conversion is allowed to erase a small epsilon.
  Future backends with flush-to-zero behavior need their own verification.
  Norms reject nonfinite inputs, affine values, negative BatchNorm variance,
  and nonfinite reductions/results. F32 reduction overflow is an error, not
  silently widened to F64.
- Softmax subtracts each row's finite maximum before exponentiation. Negative
  infinity is a supported mask with probability zero; NaN and positive infinity
  are invalid. Any all-masked row errors the entire call, returning no partial
  result. Finite extreme-logit subtraction may underflow to negative infinity,
  which correctly contributes zero. The denominator uses compensated F32
  summation so individually tiny but collectively significant probabilities
  are not discarded when the maximum appears first.
- Sigmoid branches by sign to avoid exponential overflow; SiLU is `x*sigmoid(x)`.
  Sigmoid maps negative/positive infinity to 0/1; SiLU maps negative infinity to
  negative zero (its limit) and positive infinity to positive infinity. Both
  propagate NaN. GLU's tensor API rejects nonfinite input.

## Optimization and actual checks

One optimization round: depthwise loops are reordered to reuse tap/border
calculations and update a contiguous channel slice. Channel reductions retain
their scalar order. Compiler auto-vectorization is permitted without
architecture intrinsics or unsafe code. 1D shares this implementation with a
singleton frequency axis. Ordinary Conv2d remains the direct scalar baseline;
norms, softmax and nonlinearities remain scalar except for BatchNorm's hoisted
per-channel square root. No speculative exp approximation or custom GEMM.

Cloud microbenchmark only, Linux x86_64, one AMD EPYC vCPU, Rust 1.91.1 `-O`,
generic target (no `target-cpu=native`), 1-minute load 0.00 after the run.
Seven alternating scalar/contiguous batches, 100 calls per batch, median
microseconds per call; allocation included, deterministic toy values, no bias:

| Workload | Scalar | Contiguous channels | Ratio |
| --- | ---: | ---: | ---: |
| T=128, F=40, C=32, 3×3, stride 2, symmetric pad 1 | 316.20 µs | 45.64 µs | 6.93× |
| T=256, F=1, C=513, 9×1, stride 1, time pad 4 | 1340.68 µs | 126.97 µs | 10.56× |

These figures only justify retaining the loop reordering against the deliberately
simple scalar oracle. **They say nothing about speech latency, ONNX/ggml
comparisons, WER, token parity, Mac, Windows or overall engine performance.**
There are no explicit AVX/NEON dispatch paths in this module; no AVX-specific,
NEON, ARM, Mac or Windows execution was tested.

Commands actually run (standalone, no root-manifest edit or cargo build):

```sh
rustc --version # rustc 1.91.1 (ed61e7d7e 2025-11-07)
rustfmt --edition 2021 tools/rust-speech-cpu/src/kernels/ops.rs
rustc --edition 2021 --test -D warnings \
  tools/rust-speech-cpu/src/kernels/ops.rs -o ~/.capy/work/ops-tests
~/.capy/work/ops-tests
rustc --edition 2021 --test -O -D warnings \
  tools/rust-speech-cpu/src/kernels/ops.rs -o ~/.capy/work/ops-tests-opt
~/.capy/work/ops-tests-opt
```

Both debug and optimized runs: **15 passed, 0 failed**. Every kernel has an
independent F64 formula oracle or hand-computed fixture, not just a comparison
between two loops sharing indexing. Cases include odd channel counts/tails,
non-square kernels, striding, asymmetric and entirely padded borders, absent
and present bias, per-row vs per-channel behavior, malformed shapes and parameter
lengths, population variance, tiny epsilon, extreme logits and invalid/all-masked
softmax. Wide constant/nearly-constant norm rows (1023/1024 channels) and
softmax with 1023 individually small probabilities also have regressions.
Depthwise reordered/scalar results are **bitwise equal** on the tested
cases. F64 comparisons use `abs(actual - expected) <= tolerance * (1 + abs(expected))`:
regular convolution `2e-5`; depthwise, norms and softmax at most `2e-6`;
nonlinearities/GLU at most `2e-7`. Exact integer convolution and GLU fixtures
use exact equality. These are test bounds, not a model-wide accuracy guarantee.

The graph/loader must still integrate these layouts, and real-checkpoint token
parity and backend/hardware timing remain separate Stage 1 gates.

## Slice review disposition

A Terra review was started before the parent's clarification that Stage 1 has
one integrated review. It was stopped when that instruction arrived; its
completed result landed concurrently. No delta/per-primitive review followed;
the parent's integrated review remains authoritative. It identified two
material issues: sequential F32 LayerNorm/RMSNorm summation drift and softmax
losing small denominator terms. Both were fixed with F32 compensated reductions
and the wide-row regressions above; LayerNorm additionally uses a shifted mean.
Its optional `Conv1d::output_time` allocation-bound caveat was also closed with
an explicit F32 element bound and regression. No model-wide accuracy claim is
inferred from those synthetic numerical checks.
