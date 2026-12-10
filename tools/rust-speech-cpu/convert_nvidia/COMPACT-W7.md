# Compact uniform MSE W7 pack, version 1

This is a lossless packaging change, not a new quantization recipe. It contains
one encoding of each of the 725 logical tensors: 253 W7, 445 F32, three signed
RowQ8 joint matrices, and 24 I64 batch counters. The nine protected layer-17
dense matrices are copied from original F32, never dequantized. There is no W8
fallback or duplicate W7-backed F32/RowQ8 tensor. Runtime fallback remains ORT.

## Reproduce

Use Python 3.12 and NumPy 1.26.4 in a virtual environment. From this directory:

```sh
python compact_w7.py "$ORIGINAL_F32_GGUF" "$ROWQ8_GGUF" "$MSE_W7_TABLE" "$NEW_COMPACT_FILE"
# Parakeet Ultra: append --source parakeet-ultra
python -m unittest test_compact_w7 test_mse_tables
```

All three inputs must match the pinned byte lengths and SHA-256 identities in
the exporter. Original model provenance is NVIDIA `parakeet-tdt-0.6b-v3`,
revision `541d1f99c6b0c3cd0b11a95167540bb8edefd82b`, CC-BY-4.0, as recorded by
the original converter. NVIDIA is not a dictation-app competitor. The model
licence and attribution obligations remain unchanged; this pack is not a
publication or a download-host configuration.

The exporter maps inputs read-only, writes tensor payloads in 1 MiB chunks,
and roundtrips each packed chunk before writing. It verifies the reconstructed
canonical W7 digest, the output size, and the final pinned output SHA-256 before
atomically linking the finished file to a new destination. Existing files are
never replaced. CLI failures are generic and do not echo private paths. Do not
put weights in Git or Drive. No speech, inference, calibration, or model download
is performed.

## Exact inventory

| Section | Offset | Bytes |
|---|---:|---:|
| Header | 0 | 168 |
| Metadata | 168 | 670,654 |
| Retained tensors | 670,822 | 174,238,062 |
| Packed W7 | 174,908,884 | 508,594,394 |
| **Total** | | **683,503,278** |

This is 66,496,722 bytes below the 750,000,000-byte limit. Retained payloads
occupy 174,209,584 bytes; their framing/directory is 28,478 bytes. Protected F32
payload is 88,080,384 bytes. W7 has 578,813,952 codes and 423,936 output rows.
Seven-bit packing saves exactly 72,351,744 bytes versus the canonical
580,946,138-byte W7 table. No compression dependency is needed.

SHA-256 identities:

| Object | SHA-256 |
|---|---|
| Whole pack | `b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148` |
| Metadata | `0c05a03f5b5ba1e7a9d12c37e39eccc2878717a2e163d3470e5b7ce9d494d2c7` |
| Retained | `dff1479ab8bf8474da223bfa9bca1f2db5187bdfa7d003618436e5db6bb285c9` |
| Packed W7 | `936d195047304bb8c7341d4aca05d2c78280433e7976f60a6b04a6a24b8079e1` |
| Canonical W7 | `f65106c5afab4e94c233a93280256565b5d218a5d54b1efdb08eca4ed5a4d06e` |

## Wire contract

All integers and F32 values are little-endian. There is no alignment padding,
compression, optional section, trailing data, or variable header. Section hashes
cover all section bytes, including counts and record framing. Whole-file size
and SHA-256 are pinned independently by the loader, not trusted from the file.

### Header: 168 bytes

| Offset | Type | Value |
|---:|---|---|
| 0 | bytes[8] | `VCW7PK01` |
| 8 | u32 | version = 1 |
| 12 | u32 | flags = 0 |
| 16 | u64 | metadata section bytes |
| 24 | u64 | retained section bytes |
| 32 | u64 | packed W7 section bytes |
| 40 | bytes[32] | metadata SHA-256 |
| 72 | bytes[32] | retained SHA-256 |
| 104 | bytes[32] | packed W7 SHA-256 |
| 136 | bytes[32] | canonical unpacked W7 SHA-256 |

Metadata, retained, and packed W7 sections immediately follow, in that order.

### Metadata

`count: u32 = 7`, then records in ascending ASCII key order:
`name_bytes: u16`, `value_bytes: u64`, ASCII name, opaque value bytes.

The seven names (no `parakeet.` prefix) and value lengths are:
`converter.sha256` (64), `model_config.yaml` (161386), `precision.txt` (41),
`source.txt` (282 for V3, 493 for Ultra), `tokenizer.model` (360916), `tokenizer.vocab` (101024),
`vocab.txt` (46772). Values are copied exactly from the pinned RowQ8 GGUF;
`precision.txt` still describes that source, not a second tensor encoding.
The compact magic/version defines this pack's mixed W7/F32/RowQ8 recipe.
Source GGUF payload/tensor hash tables are not duplicated. Each metadata value
is separately identity-checked by the exporter.

### Retained tensors

`count: u32 = 472`, then ascending ASCII logical tensor names, each:

1. `name_bytes: u16`
2. `kind: u8` — 0 F32, 1 signed RowQ8, 2 I64
3. `rank: u8`
4. `payload_bytes: u64`
5. `dimensions: u64[rank]` in source tensor storage order, reversing the GGUF directory's on-wire dimensions
6. ASCII name (with `.weight` where applicable, no `.rowq8_values` suffix)
7. Payload bytes

F32 payloads are copied bit-for-bit from the pinned RowQ8 GGUF, except the nine
layer-17 FFN/attention dense matrices, which come from the pinned original F32
GGUF. Shapes and payloads already use the original converter's transformed
storage layout: e.g. encoder depthwise is `[9, 1024]`, subsampling conv2/conv5
is `[3, 3, 256]`. The loader compares these directly to `storage_shape` of the
expected model shape; it must not transform or transpose the stored shape or
payload again.

RowQ8 payload = signed i8 row-major values, then `rows` LE F32 scales; three
`joint.*.weight` matrices only. Codes and scale bits are unchanged. I64 payloads
are the original eight bytes; rank is zero (logical scalar), unlike GGUF's
one-element representation. All 24 counters remain for schema validation.

### Packed W7

Magic bytes[8] = `VCPAK007`, count u32 = 253. Each record matches the canonical
`VCAFF007` table: `name_bytes: u32`, `rows: u32`, `cols: u32`, ASCII name
(without `.weight`), packed codes, `rows` u8 zero points, `rows` LE F32 scales.
Record order is layer 0 through 23 skipping 17, then `SUFFIXES` order from
`mse_tables.py` (not lexical order).

Codes are unsigned 0..127, row-major. Each consecutive group of eight codes
`q[0..8]` becomes the seven-byte little-endian representation of
`sum(q[i] << (7*i), i=0..7)`. Every matrix's code count is divisible by eight;
there are no partial groups or padding bits. Packed code byte count is
`rows * cols * 7 / 8`. Names, dimensions, zero points and F32 scale bytes do not
change. Reconstruction replaces the magic with `VCAFF007` and expands each
seven-byte group to eight codes. The entire reconstructed canonical table
must match the pinned canonical SHA-256, with no trailing bytes.

## Verification scope

Python tests check seven-bit wire bytes against an independent integer
reference, exact signed joint/F32/I64 record preservation and W7 exclusion,
all three input hash checks even with matching lengths, existing output and
publication-race no-clobber behavior, and privacy-safe CLI/import/interruption
failures.
The real private model conversion validates all pinned identities and W7
roundtrip bytes. Runtime loader parity is proved separately by
`own_v3_compact_bundle_matches_bench_bits`; exporter success alone does not
claim runtime inference, native latency, or download integration.

## Parakeet Ultra pack (pending review)

Same layout and recipe from Ultra's own F32 GGUF, RowQ8 GGUF and W7 table.
683,503,489 bytes, SHA-256
`5c29b7ab6ea1a0a9843484002d738d33a5ce27e85d10c96b1715be8dfb3cb00e`; metadata
section 670,865 bytes; canonical W7
`3283545133b11b47a951bbe31ddc13b62cbfc682d02b530090999346adf614e0`. The header
names the canonical W7 table, which selects the model's pin set at load.
