"""Throwaway spike (VOIC-29): numbers from the second pass (rolling-check state machine).
Counts and rates only. usage: analyze2.py <H> [founder_dir]"""
import glob, json, os, sys, wave
import numpy as np
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from evalcore import events, emb_file, summary

H = sys.argv[1]; F = sys.argv[2] if len(sys.argv) > 2 else None
O = os.environ.get("OUT", f"{H}/work/out2")
ONLY_CD = bool(os.environ.get("ONLY_CD"))
C, T = "3dspeaker_speech_campplus_sv_en_voxceleb_16k", "nemo_en_titanet_small"
out = {}

def takes(ev):
    res, cur = [], None
    for e in ev:
        if e["ev"] == "take_start": cur = {"td": e["t"], "from": e["audio_from"]}
        elif e["ev"] == "take_end" and cur: cur["end"] = e["t"]; cur["why"] = e["why"]; res.append(cur); cur = None
    if cur: cur["end"] = summary(ev)["audio_secs"]; cur["why"] = "eof"; res.append(cur)
    return res

def ov(iv, a, b): return sum(max(0.0, min(b, y) - max(a, x)) for x, y in iv)

def dump_bursts(path):
    bs = []
    for e in events(path):
        if e["ev"] != "verify" or "emb" not in e: continue
        if e["check"] == 0: bs.append([])
        if bs: bs[-1].append(np.array(e["emb"]))
    return bs

def fs_per_hour(bs, hours, owner, th):
    o = owner / np.linalg.norm(owner)
    return sum(any(float(e @ o / np.linalg.norm(e)) >= th for e in b) for b in bs) / hours

def lead(p):
    with wave.open(p) as w: x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
    f = x[: len(x) // 320 * 320].reshape(-1, 320); r = np.sqrt((f ** 2).mean(1) + 1e-12)
    on = np.nonzero(r > r.max() * 10 ** (-30 / 20))[0]
    return on[0] * 320 / 16000 if len(on) else 0.0

# A) other voices only, rolling checks
THS = [0.45, 0.5, 0.55, 0.6]
A = {}
for m in (() if ONLY_CD else (C, T)):
    bs = dump_bursts(f"{O}/imp_{m}.jsonl"); hrs = summary(events(f"{O}/imp_{m}.jsonl"))["audio_secs"] / 3600
    owners = sorted(glob.glob(f"{H}/work/libri/enroll_*_{m}.emb"))
    A[m[:12]] = {"hours": round(hrs, 2), "checks_per_hour": round(sum(len(b) for b in bs) / hrs),
                 **{f"th{th}": round(float(np.mean([fs_per_hour(bs, hrs, emb_file(e), th) for e in owners])), 2) for th in THS}}
    s = summary(events(f"{O}/imp_{m}.jsonl"))
    A[m[:12]]["cpu_pct_one_core_continuous_speech"] = s["cpu_pct_of_one_core_at_realtime"]
    A[m[:12]]["ms_per_check"] = round(s["embedding_ms_total"] / max(1, s["checks"]), 1)
out["libri_other_voices_false_starts_per_hour"] = A

# B) AMI owners, real runs
meta = json.load(open(f"{H}/work/ami/meta.json"))
B = {}
for th in (("0.5", "0.55") if os.environ.get("WITH_AMI") or not ONLY_CD else ()):
    r = {"owners": 0, "hours": 0.0, "false": 0, "takes": 0, "turns": 0, "started": 0, "first_word": 0, "lat": [], "take_secs": 0.0, "others_only_secs": 0.0}
    for f in sorted(glob.glob(f"{O}/ami_*_?_{th}.jsonl")):
        mt, s = os.path.basename(f).split("_")[1:3]
        v = meta[mt]["speakers"][s]; ev = events(f); tk = [t for t in takes(ev) if t["td"] > v["enroll_until"] + 1]
        own = v["intervals"]; oth = [iv for o, w in meta[mt]["speakers"].items() if o != s for iv in w["intervals"]]
        r["owners"] += 1; r["hours"] += (meta[mt]["duration"] - v["enroll_until"]) / 3600; r["takes"] += len(tk)
        for t in tk:
            if ov(own, t["td"] - 1.0, t["td"]) < 0.3: r["false"] += 1
            r["take_secs"] += t["end"] - t["from"]
            # time inside the take where only others speak
            grid = np.arange(t["from"], t["end"], 0.1)
            r["others_only_secs"] += 0.1 * sum(1 for g in grid if ov(oth, g, g + 0.1) > 0 and ov(own, g, g + 0.1) == 0)
        for a, e in v["turns"]:
            if a <= v["enroll_until"] + 1: continue
            r["turns"] += 1
            if any(t["from"] <= e and t["end"] >= a + min(1.0, e - a) for t in tk): r["started"] += 1
            if any(t["from"] <= a <= t["end"] for t in tk): r["first_word"] += 1
            r["lat"] += [t["td"] - a for t in tk if a - 1 <= t["td"] <= e and t["from"] <= a + 1]
    B[th] = {"owners": r["owners"], "hours": round(r["hours"], 2), "false_starts_per_hour": round(r["false"] / r["hours"], 2),
             "owner_turns": r["turns"], "owner_turns_in_a_take": round(r["started"] / r["turns"], 3), "first_word_in_take": round(r["first_word"] / r["turns"], 3),
             "speech_to_take_start_s_median": round(float(np.median(r["lat"])), 2) if r["lat"] else None,
             "share_of_take_time_only_others_talking": round(r["others_only_secs"] / max(1e-9, r["take_secs"]), 3)}
out["ami_same_room_meetings"] = B

# C) owner dictating with a TV on
Cr = {}
lm = json.load(open(f"{H}/work/libri/meta.json"))
for th in ("0.5", "0.55"):
    st, fw, n, false, hrs, ts, tvs, lat = 0, 0, 0, 0, 0.0, 0.0, 0.0, []
    for f in sorted(glob.glob(f"{O}/tv_*_{th}.jsonl")):
        s = os.path.basename(f).split("_")[1]; marks = lm[f"owner_tv_{s}"]; ev = events(f); tk = takes(ev)
        hrs += summary(ev)["audio_secs"] / 3600
        for t in tk:
            if ov(marks, t["td"] - 1.0, t["td"]) < 0.3: false += 1
            ts += t["end"] - t["from"]; tvs += (t["end"] - t["from"]) - ov(marks, t["from"], t["end"])
        for a, e in marks:
            n += 1
            st += any(t["from"] <= e and t["end"] >= a + 1.0 for t in tk)
            fw += any(t["from"] <= a + 0.3 <= t["end"] for t in tk)
            lat += [t["td"] - a for t in tk if a - 1 <= t["td"] <= e]
    if n == 0: continue
    Cr[th] = {"owner_utterances": n, "in_a_take": round(st / n, 3), "first_word_in_take": round(fw / n, 3),
              "tv_false_starts_per_hour": round(false / hrs, 2), "speech_to_take_start_s_median": round(float(np.median(lat)), 2) if lat else None,
              "share_of_take_time_tv_only": round(tvs / max(1e-9, ts), 3)}
out["libri_owner_with_tv_at_minus10dB"] = Cr

# D) clean owner, pre-roll 1.0 vs 0.5
Dr = {}
for pr in ("1.0", "0.5"):
    n, st, fw, lat = 0, 0, 0, []
    for f in sorted(glob.glob(f"{O}/clean_*_pr{pr}.jsonl")):
        s = os.path.basename(f).split("_")[1]
        paths = open(f"{H}/work/libri/owner_{s}.list").read().split()
        ev = events(f); tk = takes(ev); files = [e for e in ev if e["ev"] == "file"]
        for fe, p in zip(files, paths):
            a = fe["t"] + lead(p); e = fe["t"] + fe["secs"]; n += 1
            st += any(t["from"] <= e and t["end"] >= a + 1.0 for t in tk)
            fw += any(t["from"] <= a <= t["end"] for t in tk)
            lat += [t["td"] - a for t in tk if a - 1 <= t["td"] <= e]
    if n == 0: continue
    Dr[f"preroll_{pr}s"] = {"utterances": n, "in_a_take": round(st / n, 3), "first_word_in_take": round(fw / n, 3), "speech_to_take_start_s_median": round(float(np.median(lat)), 2)}
out["libri_owner_clean"] = Dr

# E) founder enrolment against everyone else (LibriSpeech + AMI, rolling checks)
if F and not ONLY_CD:
    E = {}
    for m in (C, T):
        bs = dump_bursts(f"{O}/imp_{m}.jsonl"); hrs = summary(events(f"{O}/imp_{m}.jsonl"))["audio_secs"] / 3600
        for mt in meta:
            p = f"{O}/amidump_{mt}_{m}.jsonl"; bs += dump_bursts(p); hrs += summary(events(p))["audio_secs"] / 3600
        for n in ("", "10", "30"):
            ef = f"{F}/founder{n}_{m}.emb"
            if os.path.exists(ef):
                E[f"{m[:12]}_enrol{n or '3'}"] = {"other_voices_hours": round(hrs, 2), **{f"th{th}": round(fs_per_hour(bs, hrs, emb_file(ef), th), 2) for th in [0.4, 0.45, 0.5]}}
    out["founder_enrolment_vs_other_voices_false_starts_per_hour"] = E
print(json.dumps(out, indent=1))
