import contextlib
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import struct
import sys
import tarfile
import tempfile
import urllib.request


ROOT = Path(os.environ.get("VOIC36_ROOT", "/Volumes/1tb-drive/developer/oss/.voic36"))
UPSTREAM = ROOT / "whisper.cpp"
EXPECTED = "3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d"
MODEL = "nvidia/parakeet-tdt-0.6b-v3"
REVISION = "541d1f99c6b0c3cd0b11a95167540bb8edefd82b"


def space():
    if shutil.disk_usage(ROOT).free < 10 * 1024**3:
        raise RuntimeError("DISK_FLOOR")


def fetch():
    space()
    revision = REVISION
    name = "parakeet-tdt-0.6b-v3.nemo"
    target = ROOT / name
    digest = hashlib.sha256()
    with urllib.request.urlopen(
        f"https://huggingface.co/{MODEL}/resolve/{revision}/{name}"
    ) as response, target.with_suffix(".part").open("xb") as output:
        while block := response.read(8 * 1024**2):
            space()
            digest.update(block)
            output.write(block)
    if digest.hexdigest() != EXPECTED:
        target.with_suffix(".part").unlink()
        raise RuntimeError("SOURCE_HASH")
    target.with_suffix(".part").rename(target)
    (ROOT / "provenance.json").write_text(json.dumps({
        "model": MODEL,
        "source_revision": revision,
        "source_sha256": EXPECTED,
        "source_license": "CC-BY-4.0",
        "upstream_revision": "45acbbae461c975622bdb6093176b6ddabd1b9ff",
        "conversion": "upstream converter, F16 matrices; F32 norms/biases/depthwise/subsampling convolutions",
    }, indent=2) + "\n")
    print("SOURCE_VERIFIED")


def convert():
    space()
    tempfile.tempdir = str(ROOT)
    script = UPSTREAM / "models/convert-parakeet-to-ggml.py"
    actual_revision = subprocess.check_output(
        ["git", "-C", str(UPSTREAM), "rev-parse", "HEAD"], text=True
    ).strip()
    expected_revision = "45acbbae461c975622bdb6093176b6ddabd1b9ff"
    if actual_revision != expected_revision:
        raise RuntimeError("CONVERTER_REVISION")
    original_script = subprocess.check_output([
        "git", "-C", str(UPSTREAM), "show",
        f"{expected_revision}:models/convert-parakeet-to-ggml.py",
    ])
    if script.read_bytes() != original_script:
        raise RuntimeError("CONVERTER_DIRTY")
    converter_sha256 = hashlib.sha256(original_script).hexdigest()
    spec = importlib.util.spec_from_file_location("converter", script)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)

    def extract_and_remove(archive, destination):
        space()
        with tarfile.open(archive, "r") as source:
            source.extractall(destination, filter="data")
        Path(archive).unlink()

    module.extract_nemo_archive = extract_and_remove
    with open(os.devnull, "w") as sink, contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
        module.convert_parakeet_to_ggml(
            ROOT / "parakeet-tdt-0.6b-v3.nemo", ROOT, use_f16=True, out_name="parakeet-v3-f16.bin"
        )
    output = ROOT / "parakeet-v3-f16.bin"
    digest = hashlib.file_digest(output.open("rb"), "sha256").hexdigest()
    provenance = json.loads((ROOT / "provenance.json").read_text())
    provenance.update(
        converted_sha256=digest,
        converted_bytes=output.stat().st_size,
        converter_sha256=converter_sha256,
        converter_revision=actual_revision,
    )
    (ROOT / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n")
    print(json.dumps({"status": "CONVERTED", "bytes": output.stat().st_size, "sha256": digest}))


def manifest():
    corpus = Path("/Volumes/1tb-drive/developer/oss/.moi1324/corpus/router")
    files = sorted(corpus.rglob("*.wav"))
    if len(files) != 100:
        raise RuntimeError("CORPUS_COUNT")
    os.umask(0o077)

    def audio_hash(path):
        with path.open("rb") as source:
            data = source.read(4_000_001)
        if len(data) > 4_000_000 or data[:4] != b"RIFF" or data[8:12] != b"WAVE":
            raise RuntimeError("CORPUS_AUDIO_FORMAT")
        position, spec, samples = 12, None, None
        while position + 8 <= len(data):
            kind = data[position:position + 4]
            size = struct.unpack_from("<I", data, position + 4)[0]
            start = position + 8
            if start + size > len(data):
                raise RuntimeError("CORPUS_AUDIO_FORMAT")
            if kind == b"fmt " and size >= 16:
                format_id, channels, rate = struct.unpack_from("<HHI", data, start)
                bits = struct.unpack_from("<H", data, start + 14)[0]
                if format_id == 65534 and size >= 40:
                    format_id = struct.unpack_from("<H", data, start + 24)[0]
                spec = format_id, channels, rate, bits
            elif kind == b"data":
                samples = data[start:start + size]
                break
            position = start + size + size % 2
        if spec not in [(1, 1, 16000, 16), (3, 1, 16000, 32)] or samples is None:
            raise RuntimeError("CORPUS_AUDIO_FORMAT")
        digest = hashlib.sha256(b"pcm-f32le-16000-mono-v1\0")
        if spec[0] == 3:
            if len(samples) % 4:
                raise RuntimeError("CORPUS_AUDIO_FORMAT")
            digest.update(samples)
        else:
            for (sample,) in struct.iter_unpack("<h", samples):
                digest.update(struct.pack("<f", sample / 32768.0))
        return digest.hexdigest()

    metadata = {
        row["file"]: row
        for row in map(json.loads, (corpus / "manifest.jsonl").read_text().splitlines())
    }
    records = [
        {
            "id": i,
            "wav": str(path),
            "file": path.relative_to(corpus).as_posix(),
            "lang": metadata[path.relative_to(corpus).as_posix()]["lang"],
            "audio_sha256": audio_hash(path),
        }
        for i, path in enumerate(files)
    ]
    (ROOT / "manifest.jsonl").write_text("".join(json.dumps(row) + "\n" for row in records))
    (ROOT / "smoke.jsonl").write_text(json.dumps(records[0]) + "\n")
    print("MANIFEST_READY_100")


if __name__ == "__main__":
    try:
        ROOT.mkdir(exist_ok=True)
        {"fetch": fetch, "convert": convert, "manifest": manifest}[sys.argv[1]]()
    except Exception:
        print("PREPARATION_FAILED", file=sys.stderr)
        sys.exit(1)
