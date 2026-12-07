"""Throwaway spike (VOIC-29): build one scene of real speech (LibriSpeech dev-clean, CC BY 4.0):
quiet room -> another person talks -> the owner dictates -> pause -> another person -> the owner again.
Writes scene.wav and scene.json (who speaks when) for the hands-free-spike run in --realtime mode."""
import json, os, sys, wave
import numpy as np

H = sys.argv[1]; spk = sys.argv[2] if len(sys.argv) > 2 else None
W = f"{H}/work/libri"; out = f"{H}/work/demo"; os.makedirs(out, exist_ok=True)
meta = json.load(open(f"{W}/meta.json"))
spk = spk or meta["owners"][0]
def load(p):
    with wave.open(p) as w: return np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
own = open(f"{W}/owner_{spk}.list").read().split()
imp = open(f"{W}/impostor.list").read().split()
rng = np.random.default_rng(29)
room = lambda s: (rng.standard_normal(int(s * 16000)) * 0.002).astype(np.float32)
parts, marks, t = [], [], 0.0
def add(x, who):
    global t
    if who: marks.append({"who": who, "from": round(t, 2), "to": round(t + len(x) / 16000, 2)})
    parts.append(x); t += len(x) / 16000
add(room(3), None); add(load(imp[0]), "other"); add(room(2), None); add(load(own[0]), "owner"); add(room(3), None)
add(load(imp[1]), "other"); add(room(1.5), None); add(load(own[1]), "owner"); add(room(3), None)
x = np.concatenate(parts)
with wave.open(f"{out}/scene.wav", "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000); w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())
json.dump({"owner": spk, "marks": marks}, open(f"{out}/scene.json", "w"))
print(json.dumps({"owner": spk, "marks": marks}))
