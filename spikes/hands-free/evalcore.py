"""Throwaway spike (VOIC-29): turn hands-free-spike event logs into rates. Prints counts and rates only."""
import json, sys
import numpy as np

PREROLL = 0.5

def events(path):
    return [json.loads(l) for l in open(path) if l.startswith("{")]

def emb_file(path):
    return np.array([float(x) for x in open(path).read().split(",")])

def cos(a, b):
    return float(a @ b / (np.linalg.norm(a) * np.linalg.norm(b) + 1e-9))

def bursts(evs, owner=None):
    """One burst = one VAD speech onset that went to verification; checks in order.
    Score per check: against 'owner' (embedding dumps) or the in-run score."""
    out = []
    for e in evs:
        if e["ev"] != "verify":
            continue
        s = cos(np.array(e["emb"]), owner) if owner is not None else e["score"]
        if e["check"] == 0:
            out.append({"from": e["audio_from"], "detect": e["audio_from"] + PREROLL, "checks": []})
        if out:
            out[-1]["checks"].append((e["t"], s))
    return out

def decision(b, th):
    for t, s in b["checks"]:
        if s >= th:
            return t
    return None

def summary(evs):
    return next((e for e in evs if e["ev"] == "summary"), None)

def false_starts_per_hour(bs, hours, th):
    return sum(1 for b in bs if decision(b, th) is not None) / hours

def owner_files(evs, bs, gap):
    files = [e for e in evs if e["ev"] == "file"]
    res = []
    for f in files:
        lo, hi = f["t"], f["t"] + f.get("secs", 0) + gap
        res.append([b for b in bs if lo <= b["detect"] < hi])
    return files, res

if __name__ == "__main__":
    print("library module")
