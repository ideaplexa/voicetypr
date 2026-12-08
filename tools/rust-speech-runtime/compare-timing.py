import fcntl
import json
import os
from pathlib import Path
import queue
import signal
import statistics
import subprocess
import threading
import time


ROOT = Path("/Volumes/1tb-drive/developer/oss/.voic36")
BIN = Path("/Volumes/1tb-drive/developer/oss/.crew-target/release/voicetypr-speech-spike")
SIDECAR = Path("/Volumes/1tb-drive/developer/worktrees/voic25-perf/sidecar/parakeet-swift/dist/parakeet-sidecar-aarch64-apple-darwin")
WHISPER = Path("/opt/homebrew/bin/whisper-cli")
TURBO = Path.home() / "Library/Application Support/com.ideaplexa.voicetypr/models/large-v3-turbo.bin"
children = []


def launch(args, **kwargs):
    child = subprocess.Popen(args, **kwargs)
    children.append(child)
    return child


def interrupt(_signal, _frame):
    raise InterruptedError()


def main():
    os.umask(0o077)
    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)
    if not (Path.home() / "Library/Application Support/FluidAudio/Models/parakeet-tdt-0.6b-v3").is_dir():
        raise RuntimeError()
    manifest = [json.loads(line) for line in (ROOT / "manifest.jsonl").read_text().splitlines()]
    selected = []
    for language in ["de", "en", "es", "pl"]:
        group = [r for r in manifest if r["lang"] == language]
        selected.extend(group[i] for i in [4, 12, 20])
    work = ROOT / "comparative"
    work.mkdir(exist_ok=False)
    started = time.monotonic()
    sidecar = launch(
        [str(SIDECAR)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True, encoding="utf-8", errors="replace",
    )
    responses = queue.Queue()

    def read_sidecar():
        try:
            for line in sidecar.stdout:
                try:
                    responses.put(json.loads(line))
                except ValueError:
                    pass
        except Exception:
            pass
        finally:
            responses.put({"type": "error"})

    threading.Thread(target=read_sidecar, daemon=True).start()

    def rpc(command, loaded=False):
        sidecar.stdin.write(json.dumps(command) + "\n")
        sidecar.stdin.flush()
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            response = responses.get(timeout=max(0.01, deadline - time.monotonic()))
            kind = response.get("type")
            if kind == "error":
                raise RuntimeError()
            if not loaded and kind == "transcription":
                return response
            if loaded and (kind == "ok" or (
                kind == "status" and (response.get("loaded_model") or response.get("loadedModel"))
            )):
                return response
        raise RuntimeError()

    rpc({"type": "load_model", "model_id": "parakeet-tdt-0.6b-v3", "model_version": "v3", "force_download": False}, loaded=True)

    def ours(clip, index):
        manifest_file = work / f"{index}-inputs.jsonl"
        output = work / f"{index}-ours.jsonl"
        manifest_file.write_text((json.dumps(clip) + "\n") * 2)
        child = launch([
            str(BIN), "metal", "rust", str(ROOT / "parakeet-v3-f16.bin"),
            str(manifest_file), str(output),
        ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if child.wait(timeout=120) != 0:
            raise RuntimeError()
        rows = [json.loads(line) for line in output.read_text().splitlines()]
        if len(rows) != 2 or rows[1]["status"] != "OK":
            raise RuntimeError()
        return rows[1]["wall_ms"]

    def coreml(clip, _index):
        command = {"type": "transcribe", "audio_path": clip["wav"], "language": clip["lang"]}
        rpc(command)
        start = time.monotonic()
        rpc(command)
        return (time.monotonic() - start) * 1000

    def whisper(clip, index):
        child = launch([
            str(WHISPER), "-m", str(TURBO), "-t", "3", "-l", clip["lang"],
            "-bs", "5", "-bo", "5", "-nt", "-oj",
            "-f", clip["wav"], "-of", str(work / f"{index}-whisper-warm"),
            "-f", clip["wav"], "-of", str(work / f"{index}-whisper-measured"),
        ], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
            encoding="utf-8", errors="replace")
        events = []

        def read_markers():
            try:
                for line in child.stderr:
                    if ": processing '" in line:
                        events.append(("start", time.monotonic()))
                    elif line.startswith("output_json: saving output"):
                        events.append(("end", time.monotonic()))
            except Exception:
                events.append(("error", time.monotonic()))

        reader = threading.Thread(target=read_markers, daemon=True)
        reader.start()
        result = child.wait(timeout=120)
        reader.join(timeout=5)
        if result != 0 or [event[0] for event in events] != ["start", "end", "start", "end"]:
            raise RuntimeError()
        return (events[3][1] - events[2][1]) * 1000

    engines = [("ours", ours), ("coreml", coreml), ("whisper", whisper)]
    rows = []
    with (work / "timings.jsonl").open("x") as output:
        for index, clip in enumerate(selected):
            if time.monotonic() - started > 18 * 60:
                raise RuntimeError()
            row = {"id": clip["id"], "lang": clip["lang"], "measurements": {}}
            ordered = engines[index % 3:] + engines[:index % 3]
            for name, call in ordered:
                before = os.getloadavg()[0]
                ms = call(clip, index)
                row["measurements"][name] = {
                    "warm_ms": ms, "load_before": before, "load_after": os.getloadavg()[0],
                }
            output.write(json.dumps(row) + "\n")
            output.flush()
            rows.append(row)
    maximum = max(
        max(m["load_before"], m["load_after"])
        for row in rows for m in row["measurements"].values()
    )
    ratios = {}
    for baseline in ["coreml", "whisper"]:
        values = [
            r["measurements"]["ours"]["warm_ms"] / r["measurements"][baseline]["warm_ms"]
            for r in rows
        ]
        ratios[f"ours_over_{baseline}"] = {
            "median": statistics.median(values), "min": min(values), "max": max(values),
        }
    print(json.dumps({
        "status": "OK", "basis": "interleaved_comparative_not_absolute",
        "clips": len(rows), "warmup_per_engine_per_clip": 1,
        "max_endpoint_load": maximum, "ratios": ratios,
        "whisper": "1.9.6 turbo F16 Metal beam5 best5",
        "coreml": "existing VOIC-25 sidecar V3",
    }))


if __name__ == "__main__":
    try:
        with (ROOT.parent / ".crew-gpu.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            signal.signal(signal.SIGALRM, interrupt)
            signal.alarm(19 * 60)
            try:
                main()
            finally:
                signal.alarm(0)
                signal.signal(signal.SIGTERM, signal.SIG_IGN)
                signal.signal(signal.SIGINT, signal.SIG_IGN)
                for child in children:
                    if child.poll() is None:
                        child.kill()
                    child.wait()
    except Exception:
        print("COMPARATIVE_RUN_FAILED")
        raise SystemExit(1)
