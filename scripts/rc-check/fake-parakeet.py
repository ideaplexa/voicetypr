#!/usr/bin/env -S python3 -I
"""A stand-in Parakeet sidecar for the RC hang row (macOS CI, debug builds).

Speaks the sidecar's JSON-lines protocol. Its "model" has the cost that bit
users in MOI-1686: the first inference after a load, or after it has not run
an inference for drop_after_ms, waits reload_ms (macOS recompiling a dropped
Neural Engine program). A plan file, re-read on every command, adds one-shot
faults: block the next transcribe (its answer then comes late, after the take
may have given up on it), or die in the middle of it.

Each transcription is "marker" and the take's length in whole seconds, spelt
digit by digit (23 s -> "marker bravo charlie"), so the runner can tell which
take a text belongs to. Writes nothing but protocol lines to stdout and nothing
to stderr.
"""
import json
import os
import struct
import subprocess
import sys
import time

DIGITS = ["zulu", "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india"]
loaded = None
hot_until = 0.0
blocked_warm = False


def event(name):
    with open(os.environ["VOICETYPR_FAKE_PARAKEET_PLAN"] + ".events", "a", encoding="ascii") as f:
        f.write(name + "\n")


def plan():
    path = os.environ.get("VOICETYPR_FAKE_PARAKEET_PLAN")
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, TypeError, ValueError):
        return {}


def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def status():
    return {"type": "status", "loadedModel": loaded and loaded[0], "modelVersion": loaded and loaded[1],
            "customVocabularySupported": False, "customVocabularyReady": False}


def infer(p, warm=False):
    global hot_until, blocked_warm
    started = time.monotonic()
    if warm and p.get("block_mid") and not blocked_warm:
        blocked_warm = True
        event("mid-warm")
        time.sleep(16)
    elif started >= hot_until:
        event("cold-warm" if warm else "cold-predict")
        time.sleep(p.get("reload_ms", 16000) / 1000)
    time.sleep(0.05)
    hot_until = time.monotonic() + p.get("drop_after_ms", 20000) / 1000
    return int((time.monotonic() - started) * 1000)


def wav_seconds(path):
    with open(path, "rb") as f:
        data = f.read()
    rate = block = None
    at = 12
    while at + 8 <= len(data):
        tag, size = data[at:at + 4], struct.unpack("<I", data[at + 4:at + 8])[0]
        if tag == b"fmt ":
            rate = struct.unpack("<I", data[at + 12:at + 16])[0]
            block = struct.unpack("<H", data[at + 20:at + 22])[0]
        elif tag == b"data":
            size = min(size, len(data) - at - 8) if size else len(data) - at - 8
            return size / block / rate
        at += 8 + size + (size & 1)
    raise ValueError("no data chunk")


def load(model_id, version):
    """Like the real sidecar: loading the model already loaded changes nothing."""
    global loaded, hot_until
    if loaded == (model_id, version):
        return
    loaded = (model_id, version)
    hot_until = 0.0


def transcribe(cmd, p):
    if cmd.get("model_id") and (loaded is None or loaded[0] != cmd["model_id"]):
        load(cmd["model_id"], cmd.get("model_version"))
    if loaded is None:
        return send({"type": "error", "code": "model_not_loaded", "message": "No model loaded"})
    if p.get("kill_transcribe"):
        event("worker-exit")
        time.sleep(1)
        os._exit(1)
    try:
        seconds = wav_seconds(cmd["audio_path"])
    except (OSError, KeyError, ValueError, ZeroDivisionError, struct.error):
        return send({"type": "error", "code": "file_not_found", "message": "Audio file not readable"})
    if p.get("late"):
        event("late-started")
        child = subprocess.Popen([sys.executable, "-I", __file__, "--late", str(seconds)],
                                 stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        child.wait()
        return
    if p.get("block_transcribe_ms"):
        event("final-block")
        time.sleep(p["block_transcribe_ms"] / 1000)
    infer(p)
    send({"type": "transcription", "text": marker(seconds), "segments": [], "language": "en", "duration": seconds})


def marker(seconds):
    return "marker " + " ".join(DIGITS[int(d)] for d in str(round(seconds)))


def main():
    global loaded
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            cmd = json.loads(raw)
        except ValueError:
            send({"type": "error", "code": "invalid_payload", "message": "Command payload must be a JSON object"})
            continue
        kind = cmd.get("type")
        p = plan()
        if kind in ("load_model", "download_model"):
            load(cmd.get("model_id"), cmd.get("model_version"))
            send(status())
        elif kind == "unload_model":
            loaded = None
            send(status())
        elif kind == "status":
            send(status())
        elif kind == "warmup":
            if loaded is None:
                send({"type": "warmed", "warmed": False, "ms": 0, "error": "no model"})
            else:
                send({"type": "warmed", "warmed": True, "ms": infer(p, warm=True), "error": None})
        elif kind == "transcribe":
            transcribe(cmd, p)
        elif kind == "eou_model_status":
            send({"type": "eou_model_status", "chunkMs": cmd.get("chunk_ms", 320), "downloaded": False, "path": None})
        elif kind == "shutdown":
            sys.exit(0)
        else:
            send({"type": "error", "code": "unsupported", "message": "Not supported by the test sidecar"})


if __name__ == "__main__":
    if sys.argv[1:2] == ["--late"]:
        time.sleep(16)
        try:
            send({"type": "transcription", "text": marker(float(sys.argv[2]))})
            event("late-sent")
        except BrokenPipeError:
            event("late-disconnected")
            os._exit(0)
    else:
        main()
