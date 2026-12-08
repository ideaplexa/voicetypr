import fcntl
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time


def run():
    args = sys.argv[1:]
    root = Path("/Volumes/1tb-drive/developer/oss")
    require_quiet = args[:1] == ["--require-quiet"]
    if require_quiet:
        args = args[1:]
    if len(args) != 6:
        raise RuntimeError()
    with (root / ".crew-gpu.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        return measure(args, require_quiet, root)


def measure(args, require_quiet, root):
    quiet = root / ".quiet-until"

    def quiet_active():
        try:
            return int(quiet.read_text().strip()) >= time.time()
        except (OSError, ValueError):
            return False

    start_load = os.getloadavg()[0]
    if require_quiet and (start_load >= 4 or not quiet_active()):
        print("HOST_BUSY")
        return 75
    started = time.time()
    samples = [start_load]
    quiet_samples = [quiet_active()]
    stop = threading.Event()
    parent = os.getppid()
    process = None

    def interrupt(_signal, _frame):
        raise InterruptedError()

    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)

    def sample():
        while not stop.wait(0.25):
            try:
                if os.getppid() != parent:
                    os.kill(os.getpid(), signal.SIGTERM)
                    return
                samples.append(os.getloadavg()[0])
                quiet_samples.append(quiet_active())
            except Exception:
                os.kill(os.getpid(), signal.SIGTERM)
                return

    watcher = threading.Thread(target=sample)
    watcher.start()
    try:
        process = subprocess.Popen(
            args,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            stdout, stderr = process.communicate(timeout=1200)
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate()
            print("BATCH_TIMEOUT")
            return 1
    finally:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        if process is not None and process.poll() is None:
            process.kill()
            process.communicate()
        stop.set()
        watcher.join()
    samples.append(os.getloadavg()[0])
    quiet_samples.append(quiet_active())
    if process.returncode != 0:
        print(json.dumps({"status": "RUN_FAILED", "exit": process.returncode}))
        return 1
    result = json.loads(stdout)
    result.update(
        gpu_lock_held=True,
        quiet_window_samples_covered=all(quiet_samples),
        load_sample_interval_ms=250,
        load_samples=len(samples),
        min_sampled_load=min(samples),
        max_sampled_load=max(samples),
        start_load=start_load,
        end_load=samples[-1],
        elapsed_seconds=time.time() - started,
        absolute_timing_conditions_met=max(samples) < 4 and all(quiet_samples),
        peak_footprint_bytes=None,
    )
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(run())
    except Exception:
        print("PROBE_FAILED")
        sys.exit(1)
