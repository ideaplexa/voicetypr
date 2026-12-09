# Owned scalar speech frontend

`src/frontend.rs` is an independent std-only Rust implementation for already
decoded **mono 16 kHz F32 samples**. No decoding, resampling, model import,
dithering, training augmentation or speech-accuracy claim is included.
It contains an iterative radix-2 FFT, centered STFT, power spectrum,
supplied-filterbank projection, natural log and per-channel normalization.
No engine source was copied or translated into this implementation.

## API and ownership

```rust,ignore
let config = Config::parakeet(ReferenceMode::GgmlPinned); // choose explicitly
let mut frontend = Frontend::new(config, &model_window, &model_filterbank)?;
let features = frontend.process(&mono_16khz)?;
```

`Config::parakeet(mode)` sets FFT 512, window 400, hop 160, 128 mel bins,
preemphasis 0.97, log-add epsilon 2^-24, and normalization epsilon 1e-5.
There is deliberately no default mode. The caller supplies the original
model's F32 window (`window_size` elements) and original F32 filterbank
(`mel_bins * (fft_size/2+1)` elements, **mel-major**). They are validated and
owned by the frontend. No Hann-window or mel-filter reconstruction is hidden
inside the constructor. Samples must already have the promised rate/layout;
the API cannot detect a mislabeled waveform.

Output `Features.data` is row-major `[padded_frames, mel_bins]`, not the
channel-major layout NeMo normally returns. Counts:

- `raw_frames`: number of centered STFT frames before feature padding.
- `normalization_frames`: number of frames contributing to mean/variance.
- `valid_frames`: length to propagate to the encoder's valid-length/mask path.
- `padded_frames`: actual storage rows, including any explicitly requested pad.

`process` allocates one output vector per utterance. FFT roots, permutation,
complex scratch and one-sided power scratch persist across calls. There are no
per-frame allocations, recursive FFTs, logs, unsafe code or dependencies.
Configuration/coefficient/input failures and nonfinite intermediate/final values
return a closed `Error` enum with static, content-free display messages.
Dimension overflow and recoverable allocation failure are errors.
Input must contain at least two normalization frames; empty, short and nonfinite
input is rejected in every mode, even where upstream allows a degenerate
one-frame result. With the Parakeet parameters the minimum is 320 samples for
`GgmlPinned`/`NemoMasked`, and 257 samples for `Nemo240`: reflect padding requires
N > FFT/2, separately from the two-normalization-frame minimum.
`Error::ReflectPaddingTooShort` identifies that reflection constraint.

## Explicit reference modes

The following sources were read as semantic references, not code templates:

1. ggml-org/whisper.cpp **45acbbae461c975622bdb6093176b6ddabd1b9ff**,
   [`src/parakeet.cpp`](https://github.com/ggml-org/whisper.cpp/blob/45acbbae461c975622bdb6093176b6ddabd1b9ff/src/parakeet.cpp):
   `log_mel_spectrogram`, its worker and the encoder attention-mask construction.
2. NVIDIA NeMo **d7c5d28af947ef26608af695f328ac1c439a55a8**,
   [`features.py`](https://github.com/NVIDIA/NeMo/blob/d7c5d28af947ef26608af695f328ac1c439a55a8/nemo/collections/asr/parts/preprocessing/features.py):
   `FilterbankFeatures.stft`, `get_seq_len`, `forward`, `normalize_batch`.
   `NemoMasked` means this pin's evaluation-mode, centered, constant-pad,
   power-2, natural-log/add-guard, per-feature-normalized path with
   `exact_pad=false`, `snip_edges=false`, no splicing/augmentation/gradients.
3. NVIDIA NeMo **v2.4.0**, pin
   **2381f42f6979449b5b99538f8f80135831009b51**,
   [`features.py`](https://github.com/NVIDIA/NeMo/blob/2381f42f6979449b5b99538f8f80135831009b51/nemo/collections/asr/parts/preprocessing/features.py):
   `FilterbankFeatures.stft`, `get_seq_len`, `forward`, `normalize_batch`.
   `Nemo240` implements its evaluation-mode, centered reflect-pad path with
   `exact_pad=false`, the same power/log/normalization settings described above,
   and no gradients/augmentation. Its source gates dither on `self.training`:
   evaluation requires **no RNG**, even if a nonzero dither is configured for
   training.
4. [tstt architecture documentation](https://github.com/spelabs-ai/tstt/blob/main/docs/ARCHITECTURE.md)
   is an architectural-ideas reference in the parent runtime plan, not a source
   of frontend code or numerical specifications.

For input length N, even FFT size F, window W and hop H:

| Property | `GgmlPinned` | `NemoMasked` | `Nemo240` |
|---|---|---|---|
| Signal preprocessing | y[0]=x[0]; y[i]=x[i]-a*x[i-1] | Same | Same |
| STFT sample padding | F/2 zeros each end **after** preemphasis | Same | F/2 reflected samples each end **after** preemphasis, no repeated edge |
| Window placement in FFT | floor((F-W)/2) zeros before W supplied coefficients | Same | Same |
| Raw frames | floor(N/H)+1 | Same | Same |
| Normalization frames | floor(N/H) | Same | floor(N/H)+1 |
| Variance divisor | normalization_frames-1 (sample variance) | Same | Same |
| Normalization denominator | sqrt(variance)+epsilon | Same | Same |
| Extra raw frame | Normalized and exposed to encoder | Masked to pad_value | Included in statistics, normalized and exposed |
| Encoder valid frames | raw_frames | normalization_frames | raw_frames |
| Additional feature padding | None permitted | Explicit configurable multiple | Explicit configurable multiple |

Only the nonnegative one-sided bins (including DC and Nyquist) contribute.
The FFT is unscaled; power is re²+im² without doubling the interior bins.
Log is `ln(sum(filter * power) + log_epsilon)`. There is no log10, clamp guard,
reference-max subtraction or range compression.

`pad_to_multiple=1` disables feature padding. Both NeMo modes can explicitly set
another positive multiple and finite `pad_value`; all rows from `valid_frames`
onward receive that value after normalization. The supplied mode/config must
match the model configuration: the NeMo class's generic `pad_to` default is not
implicitly asserted to be the original model's value. `GgmlPinned` rejects
nontrivial feature padding/nonzero pad values rather than silently creating a
hybrid. Every mode still requires caller-provided encoder masking downstream.

At **N=20480**, raw length is 129; normalization length is 128 in
`GgmlPinned`/`NemoMasked` and 129 in `Nemo240`.
With three stride-2, same-padding subsampling stages (ceil(length/8)),
ggml and `Nemo240` expose **17** frames; `NemoMasked` exposes **16**. Equal
ggml/2.4 frame counts do not imply equal spectra or statistics. Merely masking
the last mel frame without propagating `valid_frames` does not fix the
ggml/current-NeMo discrepancy.

NeMo v2.4.0 omits `pad_mode` from `torch.stft` (PyTorch's reflect default) and
its `get_seq_len` includes `+1`; that changes edge spectra and the normalization
population as well as encoder length. `Nemo240` names that declared oracle,
not a reconstruction of the training release. The parent reports that the
original archive identifies **2.3.0rc5**, whose exact source is unavailable,
while the model card declares **2.4**. That provenance distinction remains
unresolved; implementing this pin does not prove the archive used it.
`GgmlPinned` and `NemoMasked` retain their original versioned semantics.

## Numerical scope and tests

The FFT and its scratch/power are F32. Projection and statistics accumulate in
F64; log-mel is rounded to F32 before normalization. Statistics use
reference-centered means to preserve exactly constant channels. This preserves
the specified mathematics, but differs in reduction order/precision from both
upstream implementations (ggml groups F32 mel products; NeMo uses tensor F32
reductions and sqrt-then-square magnitude). **No mode promises bitwise
parity.** Default epsilon values are represented as F32 in this API.
Changing epsilon, preemphasis or geometry is an explicit configuration override,
not an assertion that the pinned engine used that override.

Unit tests use only deterministic numeric arrays and supplied synthetic
coefficients, never speech or model data. They cover independent complex
direct-DFT comparisons at sizes 2–512 (absolute component tolerance 3e-4);
unscaled DC/Nyquist/impulse bins; a hand-computed centered-STFT edge fixture;
preemphasis/padding order; sample variance and epsilon placement; frame-major
log-mel; an independent direct-DFT end-to-end fixture at 512/400/160/128
(normalized-feature tolerance 2e-3); mode-specific masking/padding;
20479/20480/20481 length boundaries; silence/zero-energy channels;
empty/short/nonfinite/overflowing input; invalid coefficients/configuration;
dimension overflow; and scratch/plan reuse.
Four additional `Nemo240` tests cover hand-calculated reflected edge spectra
before/after preemphasis, all-frame sample statistics with post-normalization
padding, N=256 rejection/N=257 acceptance and an independent one-statistic-frame
rejection, and N=20479/20480/20481 encoder-length boundaries.

Standalone verification (Rust 1.91.1, Linux cloud):

```sh
rustc --edition=2021 --test tools/rust-speech-cpu/src/frontend.rs \
  -o /tmp/rust-speech-frontend-tests
/tmp/rust-speech-frontend-tests
```

An independent original-maker model oracle, original supplied coefficient
parity, full encoder/token agreement and real-speech accuracy remain the
parent's gate. Numeric fixtures are not evidence of speech accuracy or
end-to-end performance. No original model/audio/transcript was downloaded,
transferred or needed here.
