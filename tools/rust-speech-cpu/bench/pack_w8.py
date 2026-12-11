"""Build the W8 benchmark-only package from one pinned set of three verified fixtures."""

import argparse
import hashlib
import math
import mmap
import struct
from contextlib import ExitStack
from pathlib import Path

INPUTS = {
    "parakeet-v3": (
        (2_509_144_992, "3cace5a1c52bbe7316f0ebdc5bdd91261d6f42970a55dc618198d8ea2866269d"),
        (906_320_672, "c909799d578c3840bf2ec160bde26641a658d912e80ece2f85d6bb25b8b7dd93"),
        (536_695_320, "29ce76f768e567b9aaba818feb106cba78c19785e4ec998e72448bc72e998f00"),
    ),
    "parakeet-ultra": (
        (2_509_145_056, "86a5378872d14aef4224d1f79b53eddff311e0e6bb97003aee6375b9087c6250"),
        (906_320_736, "f975f0b1f745f8dba6281dda5d2be1616dea09d98e7b43b7bf205cc3a211be0f"),
        (536_695_320, "b5492c98e7342e6682432e07691568c5c6b1abb0e0d15bd587d191001292169f"),
    ),
}
METADATA = (
    "converter.sha256", "model_config.yaml", "precision.txt", "source.txt", "tokenizer.model",
    "tokenizer.vocab", "vocab.txt",
)
AFFINE_NAMES = {
    f"encoder.layers.{i}.{suffix}"
    for i in range(24) if i != 17
    for suffix in (
        *(f"feed_forward{f}.linear{j}" for f in (1, 2) for j in (1, 2)),
        *(f"self_attn.linear_{s}" for s in ("q", "k", "v", "pos", "out")),
    )
}


class Reader:
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def take(self, n):
        end = self.pos + n
        if end > len(self.data):
            raise ValueError("input bounds")
        value = self.data[self.pos:end]
        self.pos = end
        return value

    def unpack(self, fmt):
        values = struct.unpack_from("<" + fmt, self.data, self.pos)
        self.pos += struct.calcsize("<" + fmt)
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
            if key.removeprefix("parakeet.") in METADATA:
                metadata[key.removeprefix("parakeet.")] = value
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
        tensors[name] = (shape, kind, offset, math.prod(shape) * {0: 4, 24: 1, 27: 8}[kind])
    base = (reader.pos + 31) & ~31
    return metadata, {
        name: (shape, kind, base + offset, size)
        for name, (shape, kind, offset, size) in tensors.items()
    }


def write_file_region(out, source, start, size):
    for p in range(start, start + size, 1 << 20):
        out.write(source[p:min(p + (1 << 20), start + size)])


def write_retained(out, original, rowq8, f32, q8):
    names = sorted(set(f32) - {name + ".weight" for name in AFFINE_NAMES})
    out.write(struct.pack("<I", len(names)))
    for name in names:
        shape = f32[name][0]
        if name in q8:
            source, descriptors = rowq8, [q8[name]]
            kind = {0: 0, 27: 2}[descriptors[0][1]]
            if kind == 2:
                shape = ()
        elif name.startswith("encoder.layers.17."):
            source, descriptors, kind = original, [f32[name]], 0
        elif name.startswith("joint."):
            source, kind = rowq8, 1
            descriptors = [q8[name + ".rowq8_values"], q8[name + ".rowq8_scales"]]
        else:
            raise ValueError("unexpected retained tensor")
        key = name.encode("ascii")
        length = sum(entry[3] for entry in descriptors)
        out.write(struct.pack("<HBBQ", len(key), kind, len(shape), length))
        out.write(struct.pack("<" + "Q" * len(shape), *shape) + key)
        for _, _, offset, size in descriptors:
            write_file_region(out, source, offset, size)


def write_affine(out, table):
    reader = Reader(table)
    if reader.unpack("8sI") != (b"VCAFF001", 219):
        raise ValueError("unexpected affine source")
    selected = {}
    for _ in range(219):
        tag_len, n, k = reader.unpack("III")
        name = reader.take(tag_len).decode("ascii")
        start = reader.pos
        size = n * (k + 5)
        reader.pos += size
        if name in AFFINE_NAMES:
            if name in selected:
                raise ValueError("duplicate affine tensor")
            selected[name] = n, k, start, size
    if reader.pos != len(table) or set(selected) != AFFINE_NAMES:
        raise ValueError("unexpected affine scope")
    out.write(struct.pack("<I", len(selected)))
    for name, (n, k, start, size) in sorted(selected.items()):
        name = (name + ".weight").encode("ascii")
        out.write(struct.pack("<HII", len(name), n, k) + name)
        write_file_region(out, table, start, size)


def pack(model, paths, output):
    with ExitStack() as stack:
        inputs = []
        for path, (size, digest) in zip(paths, INPUTS[model], strict=True):
            source = stack.enter_context(path.open("rb"))
            if path.stat().st_size != size or hashlib.file_digest(source, "sha256").hexdigest() != digest:
                raise ValueError("input identity")
            inputs.append(stack.enter_context(mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ)))
        original, rowq8, table = inputs
        _, f32 = gguf(original)
        meta, q8 = gguf(rowq8)
        with output.open("xb+") as out:
            out.write(struct.pack("<8sQQ", b"VCW8PK01", 0, 0))
            out.write(struct.pack("<I", len(METADATA)))
            for name in METADATA:
                key, value = name.encode("ascii"), meta[name]
                out.write(struct.pack("<HQ", len(key), len(value)) + key + value)
            meta_end = out.tell()
            write_retained(out, original, rowq8, f32, q8)
            retained_end = out.tell()
            write_affine(out, table)
            size = out.tell()
            out.seek(8)
            out.write(struct.pack("<QQ", meta_end - 24, retained_end - meta_end))
            out.seek(0)
            print(f"w8_pack bytes={size} sha256={hashlib.file_digest(out, 'sha256').hexdigest()}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", choices=sorted(INPUTS), default="parakeet-v3")
    for name in ("original", "rowq8", "affine", "output"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    try:
        pack(args.model, (args.original, args.rowq8, args.affine), args.output)
    except (OSError, ValueError, KeyError, struct.error):
        parser.exit(2, "W8 package generation failed\n")


if __name__ == "__main__":
    main()
