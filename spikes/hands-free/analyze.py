"""Throwaway spike (VOIC-29): all hands-free numbers. Prints counts and rates only (no names, no text).
usage: analyze.py <H> [founder_dir]"""
import glob, json, os, sys, wave
import numpy as np
sys.path.insert(0, os.path.dirname(__file__))
from evalcore import events, emb_file, bursts, decision, summary, owner_files, cos

H = sys.argv[1]; F = sys.argv[2] if len(sys.argv) > 2 else None
O = f"{H}/work/out"
MODELS = {"campplus": "3dspeaker_speech_campplus_sv_en_voxceleb_16k", "titanet_s": "nemo_en_titanet_small"}
THS = [0.35, 0.4, 0.45, 0.5, 0.55, 0.6]
R = {}

def dump_bursts(path):
    ev = events(path)
    out = []
    for e in ev:
        if e["ev"] != "verify" or "emb" not in e: continue
        if e["check"] == 0: out.append({"from": e["audio_from"], "detect": e["audio_from"] + 0.5, "checks": []})
        if out: out[-1]["checks"].append((e["t"], np.array(e["emb"])))
    return out, ev

def scored(bs, owner):
    o = owner / np.linalg.norm(owner)
    return [{**b, "checks": [(t, float(e @ o / np.linalg.norm(e))) for t, e in b["checks"]]} for b in bs]

def lead_silence(p):
    with wave.open(p) as w: x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
    f = x[: len(x) // 320 * 320].reshape(-1, 320); r = np.sqrt((f ** 2).mean(1) + 1e-12)
    on = np.nonzero(r > r.max() * 10 ** (-30 / 20))[0]
    return (on[0] * 320 / 16000) if len(on) else 0.0

for tag, m in MODELS.items():
    res = R[tag] = {}
    # ---------- LibriSpeech: other voices (read speech, "TV narration" proxy)
    imp, ev = dump_bursts(f"{O}/imp_{m}.jsonl")
    s = summary(ev); hours = s["audio_secs"] / 3600
    res["libri_impostor_hours"] = round(hours, 2)
    res["vad_only_starts_per_hour_libri"] = round(len(imp) / hours, 1)
    res["cpu"] = {"libri_impostor_run_pct_one_core": s["cpu_pct_of_one_core_at_realtime"], "embedding_ms_per_check": round(s["embedding_ms_total"] / max(1, sum(len(b["checks"]) for b in imp)), 1)}
    lib = {th: {"fs": [], "acc": [], "first": [], "lat": [], "captured": [], "tv_fs": [], "tv_acc": []} for th in THS}
    for ef in sorted(glob.glob(f"{H}/work/libri/enroll_*_{m}.emb")):
        spk = os.path.basename(ef).split("_")[1]
        owner = emb_file(ef)
        sb = scored(imp, owner)
        oev = events(f"{O}/owner_{spk}_{m}.jsonl"); ob = bursts(oev)
        files, per = owner_files(oev, ob, 2.0)
        paths = open(f"{H}/work/libri/owner_{spk}.list").read().split()
        leads = [lead_silence(p) for p in paths]
        tev = events(f"{O}/owner_tv_{spk}_{m}.jsonl"); tb = bursts(tev)
        marks = json.load(open(f"{H}/work/libri/meta.json"))[f"owner_tv_{spk}"]
        tv_hours = summary(tev)["audio_secs"] / 3600
        for th in THS:
            L = lib[th]
            L["fs"].append(sum(decision(b, th) is not None for b in sb) / hours)
            for f, bl, lead in zip(files, per, leads):
                acc = [b for b in bl if decision(b, th) is not None]
                L["acc"].append(bool(acc)); L["first"].append(bool(bl) and decision(bl[0], th) is not None)
                if acc:
                    b = acc[0]; start = f["t"] + lead
                    L["lat"].append(decision(b, th) - start); L["captured"].append(b["from"] <= start + 0.02)
            own = [any(decision(b, th) is not None and a - 0.5 <= b["detect"] <= e for b in tb) for a, e in marks]
            L["tv_acc"] += own
            tv_fs = [b for b in tb if decision(b, th) is not None and not any(a - 0.5 <= b["detect"] <= e for a, e in marks)]
            L["tv_fs"].append(len(tv_fs) / tv_hours)
    res["libri"] = {th: {"other_voice_false_starts_per_hour": round(float(np.mean(L["fs"])), 2),
                         "owner_takes_started": round(float(np.mean(L["acc"])), 3),
                         "owner_started_on_first_check": round(float(np.mean(L["first"])), 3),
                         "speech_to_take_start_s_median": round(float(np.median(L["lat"])), 2) if L["lat"] else None,
                         "first_word_in_take": round(float(np.mean(L["captured"])), 3) if L["captured"] else None,
                         "with_tv_owner_takes_started": round(float(np.mean(L["tv_acc"])), 3),
                         "with_tv_tv_false_starts_per_hour": round(float(np.mean(L["tv_fs"])), 2)} for th, L in lib.items()}
    # ---------- AMI: other people in the same room, same far-field mic
    meta = json.load(open(f"{H}/work/ami/meta.json"))
    ami = {th: {"fs": 0, "hours": 0.0, "turns": 0, "hit": 0, "captured": 0, "lat": []} for th in THS}
    vad_other = 0; ami_hours = 0.0
    for mt, mm in meta.items():
        db, dev = dump_bursts(f"{O}/ami_{mt}_{m}.jsonl")
        iv = {s: v["intervals"] for s, v in mm["speakers"].items()}
        def overlap(s, a, b): return sum(max(0, min(b, y) - max(a, x)) for x, y in iv[s])
        for spk, v in mm["speakers"].items():
            ef = f"{H}/work/ami/{mt}_{spk}_enroll_{m}.emb"
            if not os.path.exists(ef): continue
            sb = [b for b in scored(db, emb_file(ef)) if b["detect"] > v["enroll_until"] + 1]
            hrs = (mm["duration"] - v["enroll_until"]) / 3600
            others = [b for b in sb if overlap(spk, b["detect"] - 0.25, b["detect"] + 1.0) < 0.2]
            vad_other += len(others); ami_hours += hrs
            turns = [t for t in v["turns"] if t[0] > v["enroll_until"] + 1]
            for th in THS:
                A = ami[th]; A["hours"] += hrs; A["turns"] += len(turns)
                A["fs"] += sum(decision(b, th) is not None for b in others)
                for a, e in turns:
                    acc = [b for b in sb if decision(b, th) is not None and a - 0.5 <= b["detect"] <= e]
                    if acc:
                        A["hit"] += 1; A["captured"] += acc[0]["from"] <= a + 0.02; A["lat"].append(decision(acc[0], th) - a)
    res["ami_owner_hours"] = round(ami_hours, 2)
    res["vad_only_other_speaker_starts_per_hour_ami"] = round(vad_other / ami_hours, 1)
    res["ami"] = {th: {"other_people_false_starts_per_hour": round(A["fs"] / A["hours"], 2), "owner_turns": A["turns"],
                       "owner_turns_started": round(A["hit"] / A["turns"], 3), "first_word_in_take": round(A["captured"] / max(1, A["hit"]), 3),
                       "speech_to_take_start_s_median": round(float(np.median(A["lat"])), 2) if A["lat"] else None} for th, A in ami.items()}
    # ---------- the founder's own voice (embedding-only), against both public impostor sets
    if F and os.path.exists(f"{F}/founder_dump_{m}.jsonl"):
        fb, fev = dump_bursts(f"{F}/founder_dump_{m}.jsonl")
        all_imp = imp + [b for mt in meta for b in dump_bursts(f"{O}/ami_{mt}_{m}.jsonl")[0]]
        imp_hours = hours + sum(mm["duration"] for mm in meta.values()) / 3600
        files = [e for e in fev if e["ev"] == "file"]
        fr = res["founder"] = {"takes": len(files), "impostor_hours": round(imp_hours, 2)}
        for n, ef in [("enrol_3_takes", f"{F}/founder_{m}.emb"), ("enrol_10_takes", f"{F}/founder10_{m}.emb"), ("enrol_30_takes", f"{F}/founder30_{m}.emb")]:
            owner = emb_file(ef)
            so = scored(fb, owner); si = scored(all_imp, owner)
            _, per = owner_files(fev, so, 2.0)
            fr[n] = {th: {"his_takes_started": round(float(np.mean([any(decision(b, th) is not None for b in bl) for bl in per])), 3),
                          "his_takes_started_on_first_check": round(float(np.mean([bool(bl) and decision(bl[0], th) is not None for bl in per])), 3),
                          "other_voices_false_starts_per_hour": round(sum(decision(b, th) is not None for b in si) / imp_hours, 2)} for th in THS}
        fs = summary(fev)
        fr["cpu_pct_one_core_dictation_audio"] = fs["cpu_pct_of_one_core_at_realtime"]
print(json.dumps(R, indent=1))
