#!/usr/bin/env python3
"""Losslessly package the pinned Parakeet W7 recipe; no inference or quantization."""
import argparse
from contextlib import ExitStack
import hashlib
import json
import math
import mmap
import os
from pathlib import Path
import struct
import tempfile

try:
    import numpy as np
    from mse_tables import MODELS as TABLE_MODELS, SUFFIXES
except (ImportError, MemoryError, OSError, KeyboardInterrupt):
    raise SystemExit("COMPACT_W7_ENVIRONMENT_FAILED: check the documented Python and NumPy setup") from None

MAX_BYTES = 750_000_000
HEADER = struct.Struct("<8sIIQQQ32s32s32s32s")
SHARED_METADATA = {
    "model_config.yaml": "eadae985ef97451402be2faef3b240c2cae7d9cc0362c5bd00e64dfc4265ed09",
    "precision.txt": "863bb9ee355a41918016807deed2c72b3b3a99e953a083a8ae6b7a8e6b6c00b4",
    "tokenizer.model": "eacec2b0a77f336d4a2ca4a25a7047575d3c2b74de47e997f4c205126ed3135e",
    "tokenizer.vocab": "41130ff456706304a1adec782ccc9e003c4d417e8e324353d281be958cac4e17",
    "vocab.txt": "3cde1409fd78783a79b29ed4d32da57c746993856f7c8263bcb905d2e5839db7",
}
MODELS = {
    "parakeet-v3": {
        **TABLE_MODELS["parakeet-v3"],
        "rowq8_bytes": 906_320_672,
        "rowq8_sha256": "c909799d578c3840bf2ec160bde26641a658d912e80ece2f85d6bb25b8b7dd93",
        "pack_bytes": 683_503_278,
        "pack_sha256": "b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148",
        "metadata": {
            **SHARED_METADATA,
            "converter.sha256": "3313c72572cc02d57240a1645df8963d756a1839fa7cd825bab17acabb500c6c",
            "source.txt": "7c73ab32f04a1bfb686076ed362740210c98e5cd0019c0322888c478f1a40d75",
        },
    },
    # PENDING REVIEW: first-generation Ultra identities, reproduced twice; awaiting review confirmation.
    "parakeet-ultra": {
        **TABLE_MODELS["parakeet-ultra"],
        "rowq8_bytes": 906_320_864,
        "rowq8_sha256": "5115e4dd680cc9a1ab40da611215cb07b7e0a4b746b52fa32ae94b71f949f48e",
        "pack_bytes": 683_503_489,
        "pack_sha256": "5c29b7ab6ea1a0a9843484002d738d33a5ce27e85d10c96b1715be8dfb3cb00e",
        "metadata": {
            **SHARED_METADATA,
            "converter.sha256": "2b4f9fd6c7fe8464abfad0ed4e5044680771f079c4f71d6ea178f8142001840e",
            "source.txt": "789a17bc613f21733863594afe28f54d081c3f8d1a28775312480d78b43458d6",
        },
    },
}


class Reader:
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def take(self, size):
        end = self.pos + size
        if size < 0 or end > len(self.data):
            raise ValueError("truncated input")
        value = self.data[self.pos:end]
        self.pos = end
        return value

    def unpack(self, fmt):
        values = struct.unpack("<" + fmt, self.take(struct.calcsize("<" + fmt)))
        return values[0] if len(values) == 1 else values

    def string(self):
        return self.take(self.unpack("Q"))


def gguf(data):
    reader = Reader(data)
    if reader.unpack("4sI") != (b"GGUF", 3):
        raise ValueError("invalid GGUF")
    count, meta_count = reader.unpack("QQ")
    metadata = {}
    for _ in range(meta_count):
        key = reader.string().decode("ascii")
        kind = reader.unpack("I")
        if kind == 4:
            reader.unpack("I")
        elif kind == 8:
            reader.string()
        elif kind == 9 and reader.unpack("I") == 0:
            value = reader.string()
            if key.startswith("parakeet.") and key != "parakeet.tensor_hashes":
                metadata[key[9:]] = value
        else:
            raise ValueError("unsupported metadata")
    tensors = {}
    for _ in range(count):
        name = reader.string().decode("ascii")
        rank = reader.unpack("I")
        shape = tuple(reversed([reader.unpack("Q") for _ in range(rank)]))
        kind, offset = reader.unpack("IQ")
        if name in tensors or kind not in (0, 24, 27):
            raise ValueError("invalid tensor")
        size = math.prod(shape) * {0: 4, 24: 1, 27: 8}[kind]
        tensors[name] = (shape, kind, offset, size)
    base = (reader.pos + 31) & ~31
    result = {}
    for name, (shape, kind, offset, size) in tensors.items():
        if base + offset + size > len(data):
            raise ValueError("tensor bounds")
        result[name] = (shape, kind, base + offset, size)
    return metadata, result


def metadata_section(metadata, expected):
    if set(metadata) != set(expected):
        raise ValueError("metadata keys")
    result = bytearray(struct.pack("<I", len(metadata)))
    for name, value in sorted(metadata.items()):
        if hashlib.sha256(value).hexdigest() != expected[name]:
            raise ValueError("metadata identity")
        key = name.encode("ascii")
        result.extend(struct.pack("<HQ", len(key), len(value)) + key + value)
    return result


def pack_codes(codes):
    if len(codes) % 8:
        raise ValueError("code group length")
    values = np.frombuffer(codes, dtype=np.uint8).reshape(-1, 8)
    if np.any(values > 127):
        raise ValueError("code exceeds seven bits")
    packed = np.empty((len(values), 7), dtype=np.uint8)
    for column in range(7):
        packed[:, column] = (values[:, column] >> column) | (values[:, column + 1] << (7 - column))
    return packed.tobytes()


def unpack_codes(packed):
    if len(packed) % 7:
        raise ValueError("packed group length")
    values = np.frombuffer(packed, dtype=np.uint8).reshape(-1, 7)
    codes = np.empty((len(values), 8), dtype=np.uint8)
    codes[:, 0] = values[:, 0] & 127
    for column in range(1, 7):
        codes[:, column] = ((values[:, column - 1] >> (8 - column)) | (values[:, column] << column)) & 127
    codes[:, 7] = values[:, 6] >> 1
    return codes.tobytes()


def write_w7(data, stream, table_sha256):
    reader = Reader(data)
    if reader.unpack("8sI") != (b"VCAFF007", 253):
        raise ValueError("W7 header")
    stream.write(b"VCPAK007" + struct.pack("<I", 253))
    canonical = hashlib.sha256(b"VCAFF007" + struct.pack("<I", 253))
    expected_names = [f"encoder.layers.{layer}.{suffix}" for layer in range(24)
                      if layer != 17 for suffix in SUFFIXES]
    shapes = {}
    for expected in expected_names:
        header = reader.take(12)
        length, rows, cols = struct.unpack("<III", header)
        name = reader.take(length)
        if name.decode("ascii") != expected or rows * cols % 8:
            raise ValueError("W7 record")
        stream.write(header + name)
        canonical.update(header + name)
        remaining = rows * cols
        while remaining:
            count = min(remaining, 1024 * 1024)
            codes = reader.take(count)
            packed = pack_codes(codes)
            restored = unpack_codes(packed)
            if restored != codes:
                raise ValueError("packing parity")
            stream.write(packed)
            canonical.update(restored)
            remaining -= count
        tail = reader.take(rows * 5)
        stream.write(tail)
        canonical.update(tail)
        shapes[expected + ".weight"] = (rows, cols)
    if reader.pos != len(data) or canonical.hexdigest() != table_sha256:
        raise ValueError("canonical table identity")
    return shapes


def write_retained(original, rowq8, f32_tensors, q8_tensors, w7_shapes, stream):
    names = sorted(set(f32_tensors) - set(w7_shapes))
    if len(names) != 472:
        raise ValueError("retained count")
    stream.write(struct.pack("<I", len(names)))
    counts = {"f32": 0, "rowq8": 0, "i64": 0, "protected_f32": 0}
    for name in names:
        shape, _, _, _ = f32_tensors[name]
        protected = name.startswith("encoder.layers.17.") and name + ".rowq8_values" in q8_tensors
        if protected:
            source, descriptors = original, [f32_tensors[name]]
            kind = 0
            counts["protected_f32"] += 1
        elif name in q8_tensors:
            source, descriptors = rowq8, [q8_tensors[name]]
            kind = {0: 0, 27: 2}[descriptors[0][1]]
            if kind == 2:
                shape = ()
        else:
            source = rowq8
            descriptors = [q8_tensors[name + ".rowq8_values"], q8_tensors[name + ".rowq8_scales"]]
            kind = 1
            if not name.startswith("joint."):
                raise ValueError("unexpected retained RowQ8")
        counts[("f32", "rowq8", "i64")[kind]] += 1
        key = name.encode("ascii")
        length = sum(entry[3] for entry in descriptors)
        stream.write(struct.pack("<HBBQ", len(key), kind, len(shape), length))
        stream.write(struct.pack("<" + "Q" * len(shape), *shape) + key)
        for _, _, offset, size in descriptors:
            for start in range(offset, offset + size, 1024 * 1024):
                stream.write(source[start:min(start + 1024 * 1024, offset + size)])
    if counts != {"f32": 445, "rowq8": 3, "i64": 24, "protected_f32": 9}:
        raise ValueError("retained kinds")
    return counts


def section_digest(stream, start, size):
    stream.seek(start)
    digest = hashlib.sha256()
    remaining = size
    while remaining:
        block = stream.read(min(remaining, 1024 * 1024))
        if not block:
            raise ValueError("section truncated")
        digest.update(block)
        remaining -= len(block)
    return digest.digest()


def convert(original_path, rowq8_path, table_path, output, model="parakeet-v3"):
    pins = MODELS[model]
    if output.exists():
        raise ValueError("output exists")
    with ExitStack() as stack:
        inputs = []
        for path, size, digest in [(original_path, pins["f32_bytes"], pins["f32_sha256"]),
                                   (rowq8_path, pins["rowq8_bytes"], pins["rowq8_sha256"]),
                                   (table_path, pins["table_bytes"], pins["table_sha256"])]:
            source = stack.enter_context(path.open("rb"))
            if os.fstat(source.fileno()).st_size != size or hashlib.file_digest(source, "sha256").hexdigest() != digest:
                raise ValueError("input identity")
            inputs.append(stack.enter_context(mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ)))
        original, rowq8, table = inputs
        _, f32_tensors = gguf(original)
        metadata, q8_tensors = gguf(rowq8)
        meta = metadata_section(metadata, pins["metadata"])
        directory = stack.enter_context(tempfile.TemporaryDirectory(prefix="compact-w7-", dir=output.parent))
        artifact = Path(directory) / "compact.bin"
        with artifact.open("x+b") as stream:
            stream.write(bytes(HEADER.size))
            stream.write(meta)
            retained_start = stream.tell()
            w7_shapes = {f"encoder.layers.{layer}.{suffix}.weight": None for layer in range(24)
                         if layer != 17 for suffix in SUFFIXES}
            counts = write_retained(original, rowq8, f32_tensors, q8_tensors, w7_shapes, stream)
            w7_start = stream.tell()
            write_w7(table, stream, pins["table_sha256"])
            total = stream.tell()
            lengths = (len(meta), w7_start - retained_start, total - w7_start)
            if total > MAX_BYTES:
                raise ValueError("size limit")
            hashes = [section_digest(stream, start, size) for start, size in
                      zip((HEADER.size, retained_start, w7_start), lengths)]
            stream.seek(0)
            stream.write(HEADER.pack(b"VCW7PK01", 1, 0, *lengths, *hashes, bytes.fromhex(pins["table_sha256"])))
            stream.flush()
            os.fsync(stream.fileno())
            stream.seek(0)
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
            if (total, digest) != (pins["pack_bytes"], pins["pack_sha256"]):
                raise ValueError("compact artifact identity")
        os.link(artifact, output)
    return {"bytes": total, "sha256": digest, "header_bytes": HEADER.size,
            "metadata_bytes": lengths[0], "retained_bytes": lengths[1], "packed_w7_bytes": lengths[2],
            "section_sha256": [value.hex() for value in hashes], "canonical_w7_sha256": pins["table_sha256"],
            "source": model, "pin": pins["pin"],
            "retained_tensors": counts, "w7_tensors": 253}


class Parser(argparse.ArgumentParser):
    def error(self, _message):
        self.exit(2, "COMPACT_W7_ARGUMENTS_FAILED: expected three inputs and a new output file; use --help\n")


def main(argv=None):
    parser = Parser(prog="compact_w7.py", description=__doc__)
    for name in ("original", "rowq8", "table", "output"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--source", choices=sorted(MODELS), default="parakeet-v3")
    args = parser.parse_args(argv)
    os.umask(0o077)
    try:
        summary = convert(args.original, args.rowq8, args.table, args.output, args.source)
    except (OSError, ValueError, KeyError, struct.error, MemoryError, OverflowError, KeyboardInterrupt):
        parser.exit(1, "COMPACT_W7_GENERATION_FAILED: check input identity and output availability\n")
    print(json.dumps(summary, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
