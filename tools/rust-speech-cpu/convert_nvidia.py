#!/usr/bin/env python3
"""Convert only a pinned original Parakeet archive (V3 or Ultra). CPU adapters only."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import struct
import tarfile
import tempfile

NEMO_REVISION = "2381f42f6979449b5b99538f8f80135831009b51"
V3_REVISION = "541d1f99c6b0c3cd0b11a95167540bb8edefd82b"
V3_HASH = "3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d"
V3_SIZE = 2509332480
ORACLE = f"archive_nemo=2.3.0rc5\noracle_nemo=2.4.0\noracle_revision={NEMO_REVISION}\n"
SOURCES = {
    "parakeet-v3": {
        "revision": V3_REVISION,
        "sha256": V3_HASH,
        "bytes": V3_SIZE,
        "checkpoint_bytes": 2508649346,
        "source_txt": (
            f"NVIDIA parakeet-tdt-0.6b-v3\nrevision={V3_REVISION}\nsha256={V3_HASH}\n"
            f"bytes={V3_SIZE}\nlicense=CC-BY-4.0\n{ORACLE}"
        ),
    },
    "parakeet-ultra": {
        "revision": "73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b",
        "sha256": "4367fbaefd6d2fb0569540dc57e643e4318ec9f26a488bd383e5e6df0aa0b0e2",
        "bytes": 2509322240,
        "checkpoint_bytes": 2508636053,
        "source_txt": (
            "Moondream parakeet-ultra\nrevision=73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b\n"
            "sha256=4367fbaefd6d2fb0569540dc57e643e4318ec9f26a488bd383e5e6df0aa0b0e2\n"
            "bytes=2509322240\nlicense=CC-BY-4.0\n"
            f"base=NVIDIA parakeet-tdt-0.6b-v3\nbase_revision={V3_REVISION}\nbase_sha256={V3_HASH}\n"
            f"archive=v3_members_with_ultra_model_weights_ckpt\n{ORACLE}"
        ),
    },
}
MAGIC = b"GGUF"
ARCHITECTURE = "voicetypr-parakeet-tdt"
SEMANTICS = (
    "nemo240_eval_reflect_plus1;compat=nemo_masked,ggml_pinned;"
    "mono16000;full_context_buffered;prompt=blank8192;durations=0,1,2,3,4;"
    "greedy_batch_label_looping;max_symbols_per_frame=10;chunking=none;"
    "dense_row_major_original;stencils_out_kernel_channels_or_kernel_channels;"
    "static_stencil_layout_at_conversion;no_tied_aliases;calibration=none;"
    "rowq8=experimental_dense_weights_and_dynamic_activation_rows;"
    "ffn_attention_joint_only;other_weights_f32"
)
METADATA_HASHES = {
    "model_config.yaml": "eadae985ef97451402be2faef3b240c2cae7d9cc0362c5bd00e64dfc4265ed09",
    "tokenizer.model": "eacec2b0a77f336d4a2ca4a25a7047575d3c2b74de47e997f4c205126ed3135e",
    "tokenizer.vocab": "41130ff456706304a1adec782ccc9e003c4d417e8e324353d281be958cac4e17",
    "vocab.txt": "3cde1409fd78783a79b29ed4d32da57c746993856f7c8263bcb905d2e5839db7",
}


def digest_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(8 * 1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def disk_guard(path, additional=0):
    if shutil.disk_usage(path).free - additional < 10 * 1024**3:
        raise ValueError("disk reserve would fall below 10 GiB")


def expected_shapes():
    shapes = {
        "preprocessor.featurizer.window": [400],
        "preprocessor.featurizer.fb": [1, 128, 257],
        "encoder.pre_encode.out.weight": [1024, 4096],
        "encoder.pre_encode.out.bias": [1024],
    }
    for index in [0, 2, 3, 5, 6]:
        shapes[f"encoder.pre_encode.conv.{index}.weight"] = (
            [256, 256, 1, 1] if index in [3, 6] else [256, 1, 3, 3]
        )
        shapes[f"encoder.pre_encode.conv.{index}.bias"] = [256]
    for layer in range(24):
        p = f"encoder.layers.{layer}"
        for norm in ["norm_feed_forward1", "norm_feed_forward2", "norm_self_att", "norm_conv", "norm_out"]:
            for suffix in ["weight", "bias"]:
                shapes[f"{p}.{norm}.{suffix}"] = [1024]
        for ff in ["feed_forward1", "feed_forward2"]:
            shapes[f"{p}.{ff}.linear1.weight"] = [4096, 1024]
            shapes[f"{p}.{ff}.linear2.weight"] = [1024, 4096]
        shapes[f"{p}.conv.pointwise_conv1.weight"] = [2048, 1024, 1]
        shapes[f"{p}.conv.pointwise_conv2.weight"] = [1024, 1024, 1]
        shapes[f"{p}.conv.depthwise_conv.weight"] = [1024, 1, 9]
        for suffix in ["weight", "bias", "running_mean", "running_var"]:
            shapes[f"{p}.conv.batch_norm.{suffix}"] = [1024]
        shapes[f"{p}.conv.batch_norm.num_batches_tracked"] = []
        for suffix in ["pos_bias_u", "pos_bias_v"]:
            shapes[f"{p}.self_attn.{suffix}"] = [8, 128]
        for suffix in ["q", "k", "v", "out", "pos"]:
            shapes[f"{p}.self_attn.linear_{suffix}.weight"] = [1024, 1024]
    shapes["decoder.prediction.embed.weight"] = [8193, 640]
    for layer in range(2):
        for source in ["ih", "hh"]:
            shapes[f"decoder.prediction.dec_rnn.lstm.weight_{source}_l{layer}"] = [2560, 640]
            shapes[f"decoder.prediction.dec_rnn.lstm.bias_{source}_l{layer}"] = [2560]
    for name, input_width, output_width in [("joint.enc", 1024, 640), ("joint.pred", 640, 640), ("joint.joint_net.2", 640, 8198)]:
        shapes[f"{name}.weight"] = [output_width, input_width]
        shapes[f"{name}.bias"] = [output_width]
    return shapes


def q8_eligible(name, shape):
    return len(shape) == 2 and name.endswith(".weight") and (
        ".feed_forward" in name or ".self_attn.linear_" in name or name.startswith("joint.")
    )


def safe_extract(source, destination, checkpoint_bytes):
    metadata = {}
    checkpoint = destination / "model_weights.ckpt"
    with tarfile.open(source, "r:*") as archive:
        members = archive.getmembers()
        if len(members) != 6:
            raise ValueError("unexpected archive member count")
        names = set()
        for member in members:
            path = PurePosixPath(member.name)
            if path.is_absolute() or ".." in path.parts or not (member.isfile() or member.isdir()):
                raise ValueError("unsafe archive member")
            normalized = str(path)
            if normalized in names:
                raise ValueError("duplicate archive member")
            names.add(normalized)
            if member.isdir():
                if normalized != ".":
                    raise ValueError("unexpected directory")
                continue
            if len(path.parts) != 1:
                raise ValueError("unexpected nested archive member")
            key = next((key for key in METADATA_HASHES if path.name.endswith(key)), None)
            stream = archive.extractfile(member)
            if stream is None:
                raise ValueError("missing archive member")
            if key:
                if key in metadata or member.size > 1024 * 1024:
                    raise ValueError("invalid metadata member")
                value = stream.read()
                if hashlib.sha256(value).hexdigest() != METADATA_HASHES[key]:
                    raise ValueError("original metadata digest mismatch")
                metadata[key] = value
            elif path.name == "model_weights.ckpt":
                if member.size != checkpoint_bytes:
                    raise ValueError("unexpected checkpoint size")
                with checkpoint.open("xb") as output:
                    shutil.copyfileobj(stream, output, 8 * 1024 * 1024)
            else:
                raise ValueError("unexpected archive member")
    if set(metadata) != set(METADATA_HASHES) or not checkpoint.exists():
        raise ValueError("incomplete original archive")
    return checkpoint, metadata


def name_bytes(name):
    value = name.encode("ascii")
    if not 0 < len(value) <= 128:
        raise ValueError("invalid tensor name")
    return struct.pack("<H", len(value)) + value


def gguf_string(value):
    value = value.encode("utf-8") if isinstance(value, str) else value
    return struct.pack("<Q", len(value)) + value


def gguf_metadata(metadata, hashes, payload_hash):
    entries = [
        ("general.architecture", 8, gguf_string(ARCHITECTURE)),
        ("general.alignment", 4, struct.pack("<I", 32)),
        ("parakeet.schema_version", 4, struct.pack("<I", 1)),
        ("parakeet.semantic_contract", 8, gguf_string(SEMANTICS)),
        ("parakeet.payload_sha256", 8, gguf_string(payload_hash)),
    ]
    for name, value in sorted(metadata.items()):
        entries.append(("parakeet." + name, 9, struct.pack("<IQ", 0, len(value)) + value))
    value = struct.pack("<I", len(hashes))
    for name, tensor_hash in hashes:
        value += name_bytes(name) + tensor_hash
    entries.append(("parakeet.tensor_hashes", 9, struct.pack("<IQ", 0, len(value)) + value))
    data = b"".join(gguf_string(name) + struct.pack("<I", kind) + value for name, kind, value in entries)
    return len(entries), data


def convert(source, output, precision, model="parakeet-v3"):
    import numpy as np
    import torch

    torch.set_num_threads(1)
    pins = SOURCES[model]
    if source.stat().st_size != pins["bytes"] or digest_file(source) != pins["sha256"]:
        raise ValueError("original archive size or digest mismatch")
    if output.exists():
        raise ValueError("output already exists")
    disk_guard(output.parent, pins["bytes"] * 3)
    source_info = pins["source_txt"].encode("ascii")
    recipe = b"f32_original_v1" if precision == "f32" else b"rowq8_dense_activation_q8_experimental_v1"
    with tempfile.TemporaryDirectory(prefix=".parakeet-convert-", dir=output.parent) as temporary:
        temporary = Path(temporary)
        checkpoint, metadata = safe_extract(source, temporary, pins["checkpoint_bytes"])
        state = torch.load(checkpoint, map_location="cpu", weights_only=True, mmap=True)
        expected = expected_shapes()
        if set(state) != set(expected) or any(list(state[n].shape) != s for n, s in expected.items()):
            raise ValueError("original tensor manifest mismatch")
        metadata["source.txt"] = source_info
        metadata["precision.txt"] = recipe
        metadata["converter.sha256"] = digest_file(Path(__file__)).encode("ascii")
        directory = bytearray()
        offset = 0
        manifest = []
        hashes = []
        payload = temporary / "payload"
        with payload.open("xb") as stream:
            for name, shape in sorted(expected.items()):
                disk_guard(temporary)
                tensor = state[name].detach().cpu().contiguous()
                if tensor.dtype == torch.int64 and not shape and name.endswith(".num_batches_tracked"):
                    kind = 27
                    data = tensor.numpy().astype("<i8", copy=False).tobytes()
                    physical = [(name, [1], kind, data)]
                elif tensor.dtype == torch.float32 and shape and torch.isfinite(tensor).all().item():
                    original = tensor.numpy()
                    if precision == "rowq8" and q8_eligible(name, shape):
                        peaks = np.max(np.abs(original), axis=1)
                        scales = np.where(
                            peaks == 0, np.float32(1),
                            np.maximum(peaks / np.float32(127), np.nextafter(np.float32(0), np.float32(1))),
                        ).astype("<f4")
                        quantized = np.clip(
                            np.rint(original.astype(np.float64) / scales.astype(np.float64)[:, None]),
                            -127, 127,
                        ).astype("i1")
                        physical = [
                            (name + ".rowq8_values", shape, 24, quantized.tobytes()),
                            (name + ".rowq8_scales", [shape[0]], 0, scales.tobytes()),
                        ]
                    else:
                        packed = original
                        if name in ["encoder.pre_encode.conv.2.weight", "encoder.pre_encode.conv.5.weight"]:
                            packed = original[:, 0, :, :].transpose(1, 2, 0)
                        elif name.startswith("encoder.pre_encode.conv.") and name.endswith(".weight"):
                            packed = original.transpose(0, 2, 3, 1)
                        elif name.endswith(".conv.depthwise_conv.weight"):
                            packed = original[:, 0, :].transpose(1, 0)
                        data = packed.astype("<f4", copy=False).tobytes()
                        physical = [(name, list(packed.shape), 0, data)]
                else:
                    raise ValueError("unexpected original tensor dtype or nonfinite value")
                for stored_name, stored_shape, kind, data in physical:
                    digest = hashlib.sha256(data).digest()
                    directory += gguf_string(stored_name) + struct.pack("<I", len(stored_shape))
                    directory += b"".join(struct.pack("<Q", dim) for dim in reversed(stored_shape))
                    directory += struct.pack("<IQ", kind, offset)
                    stream.write(data)
                    padding = (-len(data)) % 32
                    stream.write(bytes(padding))
                    hashes.append((stored_name, digest))
                    manifest.append({"name": stored_name, "original_name": name, "original_shape": shape, "shape": stored_shape, "kind": kind,
                        "offset": offset, "bytes": len(data), "sha256": digest.hex()})
                    offset += len(data) + padding
        artifact = temporary / "artifact"
        metadata_count, metadata_bytes = gguf_metadata(metadata, hashes, digest_file(payload))
        header = MAGIC + struct.pack("<IQQ", 3, len(manifest), metadata_count)
        with artifact.open("xb") as stream:
            stream.write(header)
            stream.write(metadata_bytes)
            stream.write(directory)
            stream.write(bytes((-(len(header) + len(metadata_bytes) + len(directory))) % 32))
            with payload.open("rb") as payload_stream:
                shutil.copyfileobj(payload_stream, stream, 8 * 1024 * 1024)
            stream.flush()
            os.fsync(stream.fileno())
        artifact_hash = digest_file(artifact)
        validation = {
            "source": model, "source_sha256": pins["sha256"], "source_revision": pins["revision"],
            "artifact_sha256": artifact_hash, "artifact_bytes": artifact.stat().st_size,
            "converter_sha256": digest_file(Path(__file__)), "precision": recipe.decode(),
            "torch": torch.__version__, "numpy": np.__version__,
            "tensors": manifest,
        }
        sidecar = output.with_name(output.name + ".json")
        with sidecar.open("x") as stream:
            json.dump(validation, stream, indent=2)
            stream.write("\n")
        os.link(artifact, output)
        print(json.dumps({key: validation[key] for key in ["artifact_sha256", "artifact_bytes", "precision"]}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("original_nemo", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--precision", choices=["f32", "rowq8"], default="f32")
    parser.add_argument("--source", choices=sorted(SOURCES), default="parakeet-v3")
    args = parser.parse_args()
    convert(args.original_nemo, args.output, args.precision, args.source)


if __name__ == "__main__":
    main()
