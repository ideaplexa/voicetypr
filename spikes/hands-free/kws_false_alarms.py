"""Throwaway spike (VOIC-29): false wake-ups per hour of an open-vocabulary wake phrase
(sherpa-onnx zipformer KWS, gigaspeech 3.3M, Apache-2.0) on real speech that never says it.
usage: kws_false_alarms.py <model_dir> <list of 16 kHz wavs> [threshold]. Prints counts only."""
import os, sys, time, wave
import numpy as np
import sherpa_onnx

m, lst = sys.argv[1], sys.argv[2]
thr = float(sys.argv[3]) if len(sys.argv) > 3 else 0.25
phrases = os.environ.get("KWS_PHRASES", "HEY VOICE TYPER,START DICTATION,OK VOICE TYPER").split(",")
toks = sherpa_onnx.text2token(phrases, tokens=f"{m}/tokens.txt", tokens_type="bpe", bpe_model=f"{m}/bpe.model")
kwfile = "/Volumes/1tb-drive/developer/oss/.voic29-handsfree/work/kws_keywords.txt"
with open(kwfile, "w") as f:
    for p, t in zip(phrases, toks):
        f.write(" ".join(t) + " @" + p.replace(" ", "_") + "\n")
spot = sherpa_onnx.KeywordSpotter(
    tokens=f"{m}/tokens.txt",
    encoder=f"{m}/encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    decoder=f"{m}/decoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    joiner=f"{m}/joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx",
    num_threads=1, keywords_file=kwfile, keywords_threshold=thr, keywords_score=1.0, provider="cpu")
s = spot.create_stream()
hits, secs = {}, 0.0
c0 = time.process_time()
for p in open(lst).read().split():
    with wave.open(p) as w:
        x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
    secs += len(x) / 16000
    for i in range(0, len(x), 1600):
        s.accept_waveform(16000, x[i:i + 1600])
        while spot.is_ready(s):
            spot.decode_stream(s)
            r = spot.get_result(s)
            if r:
                hits[r] = hits.get(r, 0) + 1
                spot.reset_stream(s)
cpu = time.process_time() - c0
print({"hours": round(secs / 3600, 2), "false_wakes": hits, "false_wakes_per_hour": round(sum(hits.values()) / (secs / 3600), 2), "threshold": thr, "cpu_pct_one_core": round(100 * cpu / secs, 2)})
