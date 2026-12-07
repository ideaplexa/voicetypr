# Throwaway spike (VOIC-29): stand-in for Voicetypr's engine. Reads
# "<byte count>\n" + float32 mono 16 kHz PCM from stdin, writes one JSON line.
import json, sys, time
import numpy as np
import whisper

model = whisper.load_model(sys.argv[1], download_root=sys.argv[2])
inp = sys.stdin.buffer
while True:
    header = inp.readline()
    if not header:
        break
    n = int(header)
    audio = np.frombuffer(inp.read(n), dtype=np.float32).copy()
    t = time.time()
    r = model.transcribe(audio, language="en", fp16=False)
    print(json.dumps({"text": r["text"], "seconds": round(len(audio) / 16000, 2), "engine_ms": int((time.time() - t) * 1000)}), flush=True)
