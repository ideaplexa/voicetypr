#!/usr/bin/env python3
"""Generate a pinned, weight-only uniform W7 MSE table from an original F32 GGUF."""
import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import struct
import tempfile

try:
    import numpy as np
except (ImportError, MemoryError, OSError):
    raise SystemExit("MSE_TABLE_ENVIRONMENT_FAILED: check the documented Python and NumPy setup") from None


MODELS = {
    "parakeet-v3": {
        "pin": "reviewed",
        "f32_bytes": 2_509_144_992,
        "f32_sha256": "3cace5a1c52bbe7316f0ebdc5bdd91261d6f42970a55dc618198d8ea2866269d",
        "table_bytes": 580_946_138,
        "table_sha256": "f65106c5afab4e94c233a93280256565b5d218a5d54b1efdb08eca4ed5a4d06e",
    },
    # PENDING REVIEW: first-generation Ultra identities, reproduced twice; awaiting review confirmation.
    "parakeet-ultra": {
        "pin": "pending-review",
        "f32_bytes": 2_509_145_184,
        "f32_sha256": "845f8edafe1a1f7e8bd2837f0366da1a536c8e4dee7f3b4ba73b2693bb030f8c",
        "table_bytes": 580_946_138,
        "table_sha256": "3283545133b11b47a951bbe31ddc13b62cbfc682d02b530090999346adf614e0",
    },
}
TENSOR_COUNT = 253
CLIPS = (
    (1., 1.), (.99, .99), (.98, .98), (.96, .96), (.94, .94), (.91, .91),
    (.88, .88), (.85, .85), (.98, 1.), (.94, 1.), (.88, 1.), (1., .98),
    (1., .94), (1., .88),
)
SUFFIXES = (
    "feed_forward1.linear1", "feed_forward1.linear2", "feed_forward2.linear1",
    "feed_forward2.linear2", "self_attn.linear_q", "self_attn.linear_k",
    "self_attn.linear_v", "self_attn.linear_pos", "self_attn.linear_out",
    "conv.pointwise_conv1", "conv.pointwise_conv2",
)


def tensors(data):
    pos = 0

    def unpack(fmt):
        nonlocal pos
        values = struct.unpack_from("<" + fmt, data, pos)
        pos += struct.calcsize("<" + fmt)
        return values[0] if len(values) == 1 else values

    def string(read=True):
        nonlocal pos
        size = unpack("Q")
        pos += size
        return bytes(data[pos - size:pos]).decode("ascii") if read else None

    if unpack("4sI") != (b"GGUF", 3):
        raise ValueError("invalid GGUF header")
    count, meta = unpack("QQ")
    if (count, meta) != (725, 13):
        raise ValueError("invalid original F32 directory")
    for _ in range(meta):
        string()
        kind = unpack("I")
        if kind == 4:
            unpack("I")
        elif kind == 8:
            string(False)
        elif kind == 9 and unpack("I") == 0:
            string(False)
        else:
            raise ValueError("unsupported metadata type")
    descriptors = {}
    for _ in range(count):
        name = string()
        rank = unpack("I")
        shape = tuple(reversed([unpack("Q") for _ in range(rank)]))
        kind, offset = unpack("IQ")
        descriptors[name] = (shape, kind, offset)
    base = (pos + 31) & ~31
    for layer in range(24):
        if layer == 17:
            continue
        for suffix in SUFFIXES:
            name = f"encoder.layers.{layer}.{suffix}"
            shape, kind, offset = descriptors[name + ".weight"]
            pointwise = suffix.startswith("conv.")
            if kind != 0 or not (
                (pointwise and len(shape) == 3 and shape[2] == 1)
                or (not pointwise and len(shape) == 2)
            ):
                raise ValueError("invalid original weight layout")
            yield name, np.ndarray(shape[:2], dtype="<f4", buffer=data, offset=base + offset)


def quantize(weights, lo, hi):
    scale = np.where(lo == hi, np.float32(1), (hi - lo) / np.float32(127))
    zp = np.rint(np.clip(-lo / scale, 0, 127)).astype(np.uint8)
    bound = zp.astype(np.float32)[:, None]
    q = (np.rint(np.clip(weights / scale[:, None], -bound, 127 - bound)) + bound).astype(np.uint8)
    return q, zp, scale


def error(weights, q, zp, scale):
    return (q.astype(np.float32) - zp[:, None]) * scale[:, None] - weights


def mse_clip(weights):
    lo = np.minimum(weights.min(axis=1), np.float32(0))
    hi = np.maximum(weights.max(axis=1), np.float32(0))
    q, zp, sc = quantize(weights, lo, hi)
    base = np.square(error(weights, q, zp, sc)).sum(axis=1, dtype=np.float64)
    best = base.copy()
    for lower, upper in CLIPS[1:]:
        nq, nz, ns = quantize(weights, lo * np.float32(lower), hi * np.float32(upper))
        trial = np.square(error(weights, nq, nz, ns)).sum(axis=1, dtype=np.float64)
        keep = trial < best
        q[keep], zp[keep], sc[keep], best[keep] = nq[keep], nz[keep], ns[keep], trial[keep]
    return q, zp, sc, float(base.sum()), float(best.sum())


def write_tensor(stream, name, codes, zp, scales):
    key = name.encode("ascii")
    stream.write(struct.pack("<III", len(key), *codes.shape))
    stream.write(key)
    stream.write(codes.tobytes())
    stream.write(zp.tobytes())
    stream.write(scales.astype("<f4", copy=False).tobytes())


def convert(model_path, output, source="parakeet-v3"):
    pins = MODELS[source]
    if output.exists():
        raise ValueError("output already exists")
    with model_path.open("rb") as model:
        if os.fstat(model.fileno()).st_size != pins["f32_bytes"]:
            raise ValueError("original F32 size mismatch")
        if hashlib.file_digest(model, "sha256").hexdigest() != pins["f32_sha256"]:
            raise ValueError("original F32 SHA-256 mismatch")
        with tempfile.TemporaryDirectory(prefix="mse-tables-", dir=output.parent) as temp:
            artifact = Path(temp) / "mse.bin"
            summary = {"tensors": 0, "output_channels": 0, "weights": 0,
                       "weight_sqerr_minmax": 0., "weight_sqerr_mse": 0.}
            with mmap.mmap(model.fileno(), 0, access=mmap.ACCESS_READ) as data, artifact.open("xb") as stream:
                stream.write(b"VCAFF007" + struct.pack("<I", TENSOR_COUNT))
                for name, weights in tensors(data):
                    q, zp, scales, before, after = mse_clip(weights)
                    write_tensor(stream, name, q, zp, scales)
                    summary["tensors"] += 1
                    summary["output_channels"] += weights.shape[0]
                    summary["weights"] += weights.size
                    summary["weight_sqerr_minmax"] += before
                    summary["weight_sqerr_mse"] += after
                del weights
            with artifact.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            if (summary["tensors"], artifact.stat().st_size, digest) != (
                TENSOR_COUNT, pins["table_bytes"], pins["table_sha256"]
            ):
                raise ValueError("generated table does not match the pinned artifact")
            os.link(artifact, output)
    return {**summary, "source": source, "pin": pins["pin"], "bytes": pins["table_bytes"], "sha256": digest,
            "numpy": np.__version__}


class Parser(argparse.ArgumentParser):
    def error(self, _message):
        self.exit(2, "MSE_TABLE_ARGUMENTS_FAILED: expected a model and a new output file; use --help\n")


def main(argv=None):
    parser = Parser(prog="mse_tables.py", description=__doc__)
    parser.add_argument("model", type=Path, help="pinned original F32 GGUF")
    parser.add_argument("output", type=Path, help="new table file in an existing directory")
    parser.add_argument("--source", choices=sorted(MODELS), default="parakeet-v3")
    args = parser.parse_args(argv)
    os.umask(0o077)
    try:
        summary = convert(args.model, args.output, args.source)
    except (OSError, ValueError, KeyError, struct.error, MemoryError):
        parser.exit(1, "MSE_TABLE_GENERATION_FAILED: check input identity, output availability and recipe environment\n")
    print(json.dumps(summary, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
