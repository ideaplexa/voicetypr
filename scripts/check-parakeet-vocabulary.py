"""Release sidecar smoke test. Requires installed V3 and Ultra and the pinned Swift checkout."""
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SWIFT = ROOT / "sidecar/parakeet-swift"
FIXTURES = SWIFT / ".build/checkouts/FluidAudio/Tests/FluidAudioTests/ASR/Parakeet/SlidingWindow/Fixtures"
packs = (ROOT / "src-tauri/crates/transcript-text/src/packs.rs").read_text()
software = packs.split("const SOFTWARE_DEV_TERMS: &[&str] = &[", 1)[1].split("];", 1)[0]
pack = [{"text": term} for term in re.findall(r'"([^"]+)"', software)]
if len(pack) < 120:
    raise RuntimeError("expected the full Software and DevOps pack")
personal = [{"text": name, "aliases": ["your", "code", "release"]} for name in (
    "Zinnia Kestrel Nereid Camellia Petunia Monstera Azalea Foxglove Lupine Dahlia "
    "Marigold Begonia Carnation Hyacinth Delphinium Mistletoe Hawthorn Yarrow Ivy "
    "Forsythia Lavender Jasmine Amaranth Gardenia Rosemary"
).split()]


def request(process, **command):
    print(json.dumps(command), file=process.stdin, flush=True)
    for line in process.stdout:
        response = json.loads(line)
        if response["type"] != "progress":
            return response
    raise RuntimeError("sidecar stopped")


def words(process, **command):
    result = request(process, type="transcribe", language="en", **command)
    if result["type"] != "transcription" or not result.get("segments"):
        raise RuntimeError("missing transcription or segments")
    tokens = re.findall(r"\w+", result["text"].casefold())
    if not tokens:
        raise RuntimeError("empty fixture transcript")
    return tokens


with subprocess.Popen([SWIFT / "dist/parakeet-sidecar"], text=True, stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as sidecar:
    for version, model in [("v3", "parakeet-tdt-0.6b-v3"), ("ultra", "parakeet-ultra")]:
        config = dict(model_id=model, model_version=version)
        if request(sidecar, type="load_model", force_download=False, **config)["type"] != "status":
            raise RuntimeError(f"could not load {version}")
        for fixture in ["01-validation-request-21.4s.wav", "02-release-readiness-19.8s.wav"]:
            args = dict(audio_path=str(FIXTURES / fixture), **config)
            plain = words(sidecar, **args)
            for terms, spellings in [(pack[:50], []), (pack, []), (pack, personal), ([], [])]:
                if words(sidecar, custom_vocabulary=terms,
                         personal_vocabulary=spellings, **args) != plain:
                    raise RuntimeError(f"{version} fixture {fixture[:2]} changed words")
            print(version, fixture[:2], "unchanged with pack and personal terms", flush=True)
        request(sidecar, type="unload_model")
