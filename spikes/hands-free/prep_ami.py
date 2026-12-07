"""Throwaway spike (VOIC-29): AMI far-field meetings (CC BY 4.0) as "other people in the room".
For each meeting and participant: enrolment clips (3 solo segments, cut from the same distant mic),
and per-participant speech turns with first-word times (from the word annotations)."""
import json, os, re, sys, wave
import numpy as np

H = sys.argv[1]
A = os.path.join(H, "data/ami"); W = os.path.join(H, "work/ami"); os.makedirs(W, exist_ok=True)
meta = {}
for m in ["ES2011a", "ES2011b", "IS1009a", "IS1009b"]:
    with wave.open(f"{A}/{m}.Array1-01.wav") as w:
        audio = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16)
    words = {}
    for spk in "ABCD":
        p = f"{A}/words/{m}.{spk}.words.xml"
        if not os.path.exists(p): continue
        ws = [(float(a), float(b)) for a, b in re.findall(r'<w [^>]*starttime="([\d.]+)" endtime="([\d.]+)"', open(p, encoding="latin-1").read())]
        words[spk] = sorted(ws)
    # speech intervals per speaker = words merged across gaps < 0.5 s
    def merge(ws, gap=0.5):
        out = []
        for a, b in ws:
            if out and a - out[-1][1] < gap: out[-1][1] = max(out[-1][1], b)
            else: out.append([a, b])
        return out
    iv = {s: merge(ws) for s, ws in words.items()}
    def others_overlap(s, a, b):
        return any(x < b and y > a for o, l in iv.items() if o != s for x, y in l)
    mm = {"duration": len(audio) / 16000, "speakers": {}}
    for s, l in iv.items():
        # turns: a speaker's interval >= 1.5 s that starts after >= 1 s of their own silence
        turns = [[a, b] for i, (a, b) in enumerate(l) if b - a >= 1.5 and (i == 0 or a - l[i - 1][1] >= 1.0)]
        solo = [(a, b) for a, b in l if b - a >= 4 and not others_overlap(s, a - 0.3, b + 0.3)]
        enr = solo[:3]
        files = []
        for k, (a, b) in enumerate(enr):
            p = f"{W}/{m}_{s}_enroll{k}.wav"
            with wave.open(p, "wb") as w:
                w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
                w.writeframes(audio[int(a * 16000):int(min(b, a + 8) * 16000)].tobytes())
            files.append(p)
        open(f"{W}/{m}_{s}_enroll.list", "w").write("\n".join(files) + "\n")
        mm["speakers"][s] = {"intervals": l, "turns": turns, "enroll_until": max([b for a, b in enr], default=0), "enroll_clips": len(enr),
                             "speech_secs": sum(b - a for a, b in l)}
    meta[m] = mm
json.dump(meta, open(f"{W}/meta.json", "w"))
print({m: {s: (v["enroll_clips"], len(v["turns"])) for s, v in mm["speakers"].items()} for m, mm in meta.items()})
