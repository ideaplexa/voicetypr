"""Throwaway spike (VOIC-29): build evaluation streams from LibriSpeech dev-clean (CC BY 4.0).
Owners: 10 speakers (3 utterances to enrol, 20 as takes). Impostors: other speakers' read speech,
used as "a second voice / TV" stream. Also one owner-with-TV mix per owner (TV at -10 dB under the owner)."""
import json, os, random, subprocess, sys, wave
import numpy as np

H = sys.argv[1]
LS = os.path.join(H, "data/LibriSpeech/dev-clean")
W = os.path.join(H, "work/libri"); os.makedirs(W, exist_ok=True)
rng = random.Random(29)

def utts(spk):
    out = []
    for ch in sorted(os.listdir(os.path.join(LS, spk))):
        d = os.path.join(LS, spk, ch)
        out += [os.path.join(d, f) for f in sorted(os.listdir(d)) if f.endswith(".flac")]
    return out

def wav(flac):
    dst = os.path.join(W, os.path.basename(flac).replace(".flac", ".wav"))
    if not os.path.exists(dst):
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-i", flac, "-ar", "16000", "-ac", "1", dst], check=True)
    return dst

def load(p):
    with wave.open(p) as w: return np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
def save(p, x):
    with wave.open(p, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000); w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())

spks = sorted(os.listdir(LS))
owners, others = spks[:10], spks[10:]
meta = {"owners": owners, "impostors": others}
for s in owners:
    u = utts(s)
    open(os.path.join(W, f"enroll_{s}.list"), "w").write("\n".join(wav(x) for x in u[:3]) + "\n")
    open(os.path.join(W, f"owner_{s}.list"), "w").write("\n".join(wav(x) for x in u[3:23]) + "\n")
imp = [x for s in others for x in utts(s)]
rng.shuffle(imp)
imp_w, total = [], 0.0
for x in imp:
    p = wav(x); n = os.path.getsize(p) / 32000
    imp_w.append(p); total += n
    if total > 2 * 3600: break
open(os.path.join(W, "impostor.list"), "w").write("\n".join(imp_w) + "\n")
meta["impostor_hours"] = total / 3600

# owner dictating with a TV on: owner takes 2.5 s apart, continuous other-speaker speech underneath at -10 dB.
tv_pool = imp_w[::-1]
for s in owners:
    parts, marks, t = [np.zeros(int(2.5 * 16000), np.float32)], [], 2.5
    for p in open(os.path.join(W, f"owner_{s}.list")).read().split():
        x = load(p); marks.append([t, t + len(x) / 16000]); parts += [x, np.zeros(int(2.5 * 16000), np.float32)]; t += len(x) / 16000 + 2.5
    own = np.concatenate(parts)
    bg = np.concatenate([load(p) for p in tv_pool[:200]])
    tv_pool = tv_pool[200:] + tv_pool[:200]
    bg = np.resize(bg, len(own))
    rms = lambda v: np.sqrt(np.mean(v[np.abs(v) > 1e-3] ** 2))
    bg *= rms(own) / rms(bg) * 10 ** (-10 / 20)
    save(os.path.join(W, f"owner_tv_{s}.wav"), own + bg)
    meta[f"owner_tv_{s}"] = marks
json.dump(meta, open(os.path.join(W, "meta.json"), "w"))
print(json.dumps({"owners": len(owners), "impostor_hours": round(meta["impostor_hours"], 2)}))
