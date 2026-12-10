# Reproduce the uniform W7 MSE table

`mse_tables.py` is an offline, weight-only converter for the experimental
affine benchmark table. It does not change the app or the runtime and does
not consume recordings, activations, calibration manifests or transcripts.
It includes neither bias correction nor learned rounding. This recipe is
fixed, not a configurable search or an accuracy claim.

## Source and licences

The original maker is NVIDIA, not a dictation-app vendor. Use only
[`nvidia/parakeet-tdt-0.6b-v3`](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3/tree/541d1f99c6b0c3cd0b11a95167540bb8edefd82b)
at revision `541d1f99c6b0c3cd0b11a95167540bb8edefd82b`.
The pinned [model card](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3/blob/541d1f99c6b0c3cd0b11a95167540bb8edefd82b/README.md)
declares [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), which permits
commercial use with attribution. Credit NVIDIA, retain the licence link,
and identify conversion and W7 quantization as modifications; NVIDIA does
not endorse this derived table. No model files are included here.

This generator and its GGUF reader reuse our reviewed weight-only MSE
method and original table-converter logic. No third-party quantization
source was copied. Repository source licensing is recorded in the root
[`LICENSE`](../../../LICENSE) (AGPL-3.0); this tooling does not relicense it
or the model. NumPy is BSD-3-Clause; Python is PSF-licensed. The separate
original-archive converter uses PyTorch (BSD-3-Clause).

## Exact input and output

| Artifact | Bytes | SHA-256 |
|---|---:|---|
| Original NVIDIA `.nemo` archive | 2,509,332,480 | `3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d` |
| Original F32 GGUF | 2,509,144,992 | `3cace5a1c52bbe7316f0ebdc5bdd91261d6f42970a55dc618198d8ea2866269d` |
| Uniform W7 MSE table | 580,946,138 | `f65106c5afab4e94c233a93280256565b5d218a5d54b1efdb08eca4ed5a4d06e` |
| Ultra `.nemo` archive (V3 members, Ultra checkpoint) | 2,509,322,240 | `4367fbaefd6d2fb0569540dc57e643e4318ec9f26a488bd383e5e6df0aa0b0e2` |
| Ultra F32 GGUF (pending review) | 2,509,145,184 | `845f8edafe1a1f7e8bd2837f0366da1a536c8e4dee7f3b4ba73b2693bb030f8c` |
| Ultra W7 MSE table (pending review) | 580,946,138 | `3283545133b11b47a951bbe31ddc13b62cbfc682d02b530090999346adf614e0` |

Pass `--source parakeet-ultra` to `convert_nvidia.py` and `mse_tables.py` for
Parakeet Ultra; the default is `parakeet-v3`. Each source checks only its own
pins.

Produce the F32 GGUF using the adjacent `convert_nvidia.py` as documented in
[`PARAKEET.md`](../PARAKEET.md). Its source is embedded by hash in the GGUF,
so changing that converter, including whitespace, changes the input artifact.
The table generator verifies the complete input size and hash before parsing;
it is deliberately not a general GGUF reader.

Run from `tools/rust-speech-cpu` using Python 3.12+ (validated on Python
3.12.3, NumPy 2.5.5, Linux x86-64):

```sh
python3 -m venv .venv-mse
.venv-mse/bin/python -m pip install numpy==2.5.5

# Only if the pinned F32 GGUF is unavailable. Set CPU_CONVERTER_PYTHON to
# a Python interpreter provisioned with CPU PyTorch and NumPy per PARAKEET.md.
"$CPU_CONVERTER_PYTHON" convert_nvidia.py ORIGINAL.nemo ORIGINAL_F32.gguf --precision f32

.venv-mse/bin/python convert_nvidia/mse_tables.py ORIGINAL_F32.gguf MSE_W7.bin
.venv-mse/bin/python -m unittest discover -s convert_nvidia -p test_mse_tables.py
```

The output parent directory must exist and the output file must not exist.
Generation uses a temporary file in that directory and publishes it only
after matching the pinned table size and SHA-256. Existing outputs are never
overwritten; handled failures remove their temporary output. A hard kill or
lost machine can leave a private `mse-tables-*` directory; remove only the
stale directory from the job you own. Success prints
only numeric counts, squared errors, NumPy version and the model-derived
table identity. There is no download, inference or runtime integration step.
Allow approximately 581 MB of free space for the table in addition to the
input model. Keep generated weights outside source control.

## Frozen recipe and wire format

There are 253 tensors, 423,936 output channels and 578,813,952 weights.
Visit encoder layers 0 through 23 in order, excluding layer 17. Within each
layer visit, in order: FFN1 linear1/linear2, FFN2 linear1/linear2, attention
q/k/v/pos/out, then convolution pointwise1/pointwise2. The pointwise weights
are flattened from `[out, in, 1]` to `[out, in]`. All included weights use
W7, including pointwise weights. Other model tensors are not in this table.

For each output channel, form `lo = min(min(weights), 0)` and
`hi = max(max(weights), 0)`. Consider these fixed lower/upper multipliers in
exactly this order:

```text
(1,1), (.99,.99), (.98,.98), (.96,.96), (.94,.94), (.91,.91),
(.88,.88), (.85,.85), (.98,1), (.94,1), (.88,1), (1,.98),
(1,.94), (1,.88)
```

Multiply the original bounds in F32, retaining zero. For each candidate:

* `scale = (hi - lo) / 127` in F32; an all-zero channel uses scale 1.
* `zp = rint(clip(-lo / scale, 0, 127))`, stored as U8.
* `q = rint(clip(weights / scale, -zp, 127 - zp)) + zp`, stored as U8.
* `rint` is ties-to-even **before** adding the zero point.
* Reconstruct `(q - zp) * scale` in F32, subtract the original weights,
  square in F32, and sum each channel in F64. Select a candidate only for
  strictly smaller squared error; equal errors preserve the earlier choice.
  Minimizing that sum is equivalent to minimizing MSE within a channel.

Do not substitute F64 division, percentile ranges, random search, a different
candidate order or a different error reduction: these are different recipes.
Other environments may be used, but only the pinned full output hash counts
as exact reproduction. No activation data or speech is used in this process.

The file starts with ASCII `VCAFF007`, followed by little-endian U32 count
253. Each tensor contains three little-endian U32 values (ASCII name length,
output channels, input width), the name without `.weight` or a terminator,
row-major U8 codes, one U8 zero point per output channel, and one little-endian
F32 scale per output channel. There is no padding, bias payload or trailer.

The numerical regression pins exact channel selection, half-integer ties,
zero and one-sided ranges, strict improvement, and serialized bytes. CLI
regressions check that errors do not echo private paths or show tracebacks.
None of these checks measure speech quality. Full regeneration must match
the output identity above; the CLI enforces that check.
