#!/usr/bin/env python3
# /// script
# requires-python = ">=3.9"
# dependencies = ["pyarrow==18.1.0"]
# ///
"""Fetch corti/med-dictate German and French: real dictated medical notes with
spoken punctuation ("Doppelpunkt", "virgule", "neuer Absatz").

Evaluation-only licence (CDLA-Permissive-2.0 plus Corti's addendum): never
train on it, never commit it. LICENCE.md is saved beside the audio.

  uv run scripts/real-speech/fetch_med_dictate.py --out <dir>   (needs ffmpeg)

Writes <dir>/manifest.jsonl for scripts/perf-harness.mjs (reference = the
written form) plus each clip's spoken form, for score_spoken_punctuation.mjs.
"""
import argparse, io, json, os, subprocess, sys, urllib.request

import pyarrow.parquet as pq

REVISION = "2a840558d221b4f306c52419d58f93270ea599bb"
BASE = f"https://huggingface.co/datasets/corti/med-dictate/resolve/{REVISION}"
LANGS = ["de", "fr"]


def fetch(url, dest):
    if not os.path.exists(dest):
        subprocess.run(["curl", "-fsSL", "--retry", "5", "-o", dest + ".part", url], check=True)
        os.replace(dest + ".part", dest)
    return dest


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    out = os.path.abspath(ap.parse_args().out)
    repo = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
    if out == repo or out.startswith(repo + os.sep):
        sys.exit("--out must be outside the repository: audio is never committed")
    cache = os.path.join(out, ".cache", REVISION)
    os.makedirs(cache, exist_ok=True)
    meta = os.path.join(out, "corpus-meta.json")
    if os.path.exists(meta) and json.load(open(meta, encoding="utf-8")).get("revision") != REVISION:
        sys.exit("--out holds audio from another med-dictate revision; use an empty folder")
    fetch(f"{BASE}/LICENCE.md", os.path.join(out, "LICENCE.md"))
    manifest = []
    for lang in LANGS:
        table = pq.read_table(fetch(f"{BASE}/{lang}/test-00000-of-00001.parquet",
                                    os.path.join(cache, f"{lang}.parquet"))).to_pylist()
        os.makedirs(os.path.join(out, lang), exist_ok=True)
        for row in table:
            name = f"{lang}/{row['id']}.wav"
            dest = os.path.join(out, name)
            if not os.path.exists(dest):
                subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-i", "pipe:0", "-ar", "16000", "-ac", "1",
                                "-f", "wav", dest + ".part"], input=row["audio"]["bytes"], check=True)
                os.replace(dest + ".part", dest)
            manifest.append({"file": name, "lang": lang, "bucket": "med-dictate",
                             "reference": row["transcription_formatted"],
                             "reference_spoken": row["transcription"],
                             "clip_id": f"corti/med-dictate/{lang}/{row['id']}"})
        print(f"{lang}: {len(table)} recordings", flush=True)
    with open(os.path.join(out, "manifest.jsonl"), "w", encoding="utf-8") as fh:
        for row in manifest:
            fh.write(json.dumps(row, ensure_ascii=False) + "\n")
    with open(os.path.join(out, "corpus-meta.json"), "w", encoding="utf-8") as fh:
        json.dump({"type": "real", "source": "corti/med-dictate", "revision": REVISION,
                   "licence": "CDLA-Permissive-2.0 with evaluation-only addendum"}, fh, indent=1)
    print(f"Wrote {len(manifest)} recordings to {out}")


if __name__ == "__main__":
    main()
