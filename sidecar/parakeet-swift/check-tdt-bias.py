"""Release Core ML fixture gate. See README for the optional LibriSpeech input."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
FIXTURES = HERE / ".build/checkouts/FluidAudio/Tests/FluidAudioTests/ASR/Parakeet/SlidingWindow/Fixtures"
BINARY = HERE / "dist/parakeet-sidecar"
SOURCE = (HERE.parents[1] / "src-tauri/crates/transcript-text/src/packs.rs").read_text()
PACKS = ["SOFTWARE_DEV", "FINANCE", "LEGAL_EN", "MEDICAL_EN_DE"]
MODELS = [("v3", "parakeet-tdt-0.6b-v3"), ("ultra", "parakeet-ultra")]


def pack(name):
    body = SOURCE.split(f"const {name}_TERMS: &[&str] = &[", 1)[1].split("];", 1)[0]
    terms = re.findall(r'"([^"]+)"', body)
    if len(terms) < 120:
        raise RuntimeError("incomplete pack")
    return terms


def request(process, **command):
    print(json.dumps(command), file=process.stdin, flush=True)
    for line in process.stdout:
        response = json.loads(line)
        if response["type"] != "progress":
            return response
    raise RuntimeError("sidecar stopped")


def words(result):
    return re.findall(r"\w+", result[0].casefold())


def technical_clip(directory):
    audio = directory / "technical.aiff"
    wav = directory / "technical.wav"
    text = ("The list includes Clippy, PyTorch, CUDA, Vulkan, Kafka, Prometheus, "
            "Grafana, Rust, Python and several more.")
    subprocess.run(["say", "-v", "Samantha", "-o", audio], input=text, text=True, check=True)
    subprocess.run(["afconvert", "-f", "WAVE", "-d", "LEI16@16000", "-c", "1", audio, wav], check=True)
    return wav


def speech_clips(directory, source):
    import duckdb

    if hashlib.sha256(source.read_bytes()).hexdigest() != "4e69a06fa5edc90921e5e7e39a7084881f8b3ed9c805c574f4f39c6fde27c603":
        raise RuntimeError("unexpected speech sample")
    rows = duckdb.execute("select audio.bytes, text from read_parquet(?) order by id", [str(source)])
    clips = []
    for index, (data, text) in enumerate(rows.fetchall()):
        terms = list(dict.fromkeys(re.findall(r"\b[a-z]{6,}\b", text.lower())))[:25]
        if terms:
            file = directory / f"{index}.wav"
            subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-ar", "16000", "-ac", "1", file],
                           input=data, check=True)
            clips.append((file, terms, text.lower()))
    return clips


def check(process, version, model, size, technical, clips):
    config = dict(model_id=model, model_version=version)
    status = request(process, type="load_model", force_download=False, **config)
    if status["type"] != "status" or not status.get("customVocabularyReady"):
        raise RuntimeError(f"could not load vocabulary support for {version}")

    def decode(fixture, terms=()):
        result = request(process, type="transcribe", language="en", audio_path=str(fixture),
                         personal_vocabulary=[{"text": text} for text in terms], **config)
        if result["type"] != "transcription" or not result.get("segments") or not result["text"]:
            raise RuntimeError("missing transcript or segments")
        return result["text"], result["segments"]

    fixtures = sorted(FIXTURES.glob("0[123]-*.wav"))
    if len(fixtures) != 3:
        raise RuntimeError("missing negative fixtures")
    changed = total = 0
    for fixture in fixtures:
        plain = decode(fixture)
        for name in PACKS:
            result = decode(fixture, pack(name)[:size])
            total += len(words(plain))
            if words(plain) != words(result):
                print(version, size, fixture.name[:2], name, "changed", flush=True)
                changed += 1
        if decode(fixture) != plain:
            raise RuntimeError("empty-list text or segment drift")
    print(version, size, "changed negatives", changed, "/ 12, baseline words", total, flush=True)

    vocab = FIXTURES / "Vocabulary"
    near = vocab / "sort-of-shell.wav"
    same = words(decode(near)) == words(decode(near, ["Sora"]))
    print(version, size, "near-match unchanged", int(same), "/ 1", flush=True)
    # Track this known hard example separately from the aggregate recall gate.
    name = vocab / "solanki.wav"
    before = words(decode(name))
    after = words(decode(name, pack(PACKS[0])[:size - 1] + ["Solanki"]))
    print(version, size, "human surname before/after", int("solanki" in before),
          int("solanki" in after), flush=True)

    # Last two entries ensure the 120-term run really reaches beyond the cap.
    targets = ["CUDA", "Vulkan"]
    terms = [t for t in pack(PACKS[0]) if t not in targets][:size - 2] + targets
    base = words(decode(technical))
    biased = words(decode(technical, terms))
    recovered = sum(t.lower() not in base and t.lower() in biased for t in targets)
    print(version, size, "new technical recoveries (synthetic)", recovered, "/ 2", flush=True)
    passed = changed == 0 and same and recovered > 0
    if clips:
        hits = gained = lost = count = drift = 0
        pool = pack(PACKS[0]) + pack("LEGAL_EN")
        for file, reference, text in clips:
            plain = words(decode(file))
            if size == 25:
                guided = words(decode(file, reference))
                hits += len(set(reference).intersection(plain))
                gained += len(set(reference).intersection(guided).difference(plain))
                lost += len(set(reference).intersection(plain).difference(guided))
                count += len(reference)
            else:
                absent = [t for t in pool if t.lower() not in text and t.lower() not in plain][:size]
                drift += words(decode(file, absent)) != plain
        if size == 25:
            print(version, "human reference hits", hits, "->", hits + gained - lost,
                  "/", count, "lost", lost, flush=True)
            passed &= gained > 0 and lost == 0
        else:
            print(version, "human distractor drift", drift, "/", len(clips), flush=True)
            passed &= drift == 0
    request(process, type="unload_model")
    return passed


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--librispeech", type=Path)
    args = parser.parse_args()
    passed = True
    with tempfile.TemporaryDirectory() as scratch:
        technical = technical_clip(Path(scratch))
        clips = speech_clips(Path(scratch), args.librispeech) if args.librispeech else []
        for size, flags in [(25, []), (120, ["--tdt-bias-benchmark"])]:
            with subprocess.Popen([BINARY, *flags], text=True, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as sidecar:
                for version, model in MODELS:
                    passed &= check(sidecar, version, model, size, technical, clips)
    if not passed:
        raise SystemExit("fixture gate failed")
