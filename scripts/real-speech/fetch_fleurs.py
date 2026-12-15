#!/usr/bin/env python3
"""Fetch the real-speech accuracy sample: FLEURS test clips for eight languages.

FLEURS (Google, CC-BY-4.0) is read Wikipedia sentences recorded by native
speakers, with a cased, punctuated reference (raw_transcription). Audio is
downloaded from a pinned dataset revision into a folder you choose, outside
the repository; nothing here is ever committed.

  python3 scripts/real-speech/fetch_fleurs.py --out <dir>            # fetch the pinned clips
  python3 scripts/real-speech/fetch_fleurs.py --out <dir> --select   # re-pick clips, rewrite fleurs-clips.json

The pinned clip list (fleurs-clips.json beside this file) names one recording
of the same 100 FLEURS sentences in every language, so the languages read the
same content. Writes <dir>/manifest.jsonl and <dir>/corpus-meta.json for
scripts/perf-harness.mjs.
"""
import argparse, csv, json, os, random, subprocess, sys, tarfile, urllib.request

REVISION = "70bb2e84b976b7e960aa89f1c648e09c59f894dd"
BASE = f"https://huggingface.co/datasets/google/fleurs/resolve/{REVISION}/data"
LANGS = {"en": "en_us", "de": "de_de", "fr": "fr_fr", "es": "es_419",
         "it": "it_it", "pt": "pt_br", "nl": "nl_nl", "pl": "pl_pl"}
CLIPS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fleurs-clips.json")
SEED = 20261128
PER_LANGUAGE = 100

csv.field_size_limit(sys.maxsize)


def fetch(url, dest):
    if os.path.exists(dest):
        return dest
    tmp = dest + ".part"
    subprocess.run(["curl", "-fL", "--retry", "5", "--retry-delay", "3", "-C", "-", "-o", tmp, url], check=True)
    os.replace(tmp, dest)
    return dest


def read_tsv(path):
    rows = []
    with open(path, encoding="utf-8", newline="") as fh:
        for r in csv.reader(fh, delimiter="\t", quoting=csv.QUOTE_NONE):
            rows.append({"sentence_id": r[0], "file": r[1], "raw": r[2], "normalized": r[3],
                         "num_samples": int(r[5]), "gender": r[6]})
    return rows


def select(tables):
    shared = set.intersection(*({r["sentence_id"] for r in rows} for rows in tables.values()))
    rng = random.Random(SEED)
    picked = sorted(rng.sample(sorted(shared, key=int), PER_LANGUAGE), key=int)
    clips = {}
    for lang, rows in tables.items():
        by_sentence = {}
        for r in rows:
            by_sentence.setdefault(r["sentence_id"], []).append(r["file"])
        clips[lang] = [{"sentence_id": s, "file": rng.choice(sorted(by_sentence[s]))} for s in picked]
    return {"dataset": "google/fleurs", "revision": REVISION, "split": "test", "seed": SEED,
            "configs": LANGS, "clips": clips}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--select", action="store_true", help="re-pick the clips and rewrite fleurs-clips.json")
    ap.add_argument("--keep-archives", action="store_true")
    args = ap.parse_args()
    out = os.path.abspath(args.out)
    repo = os.path.abspath(os.path.join(os.path.dirname(CLIPS), "..", ".."))
    if out == repo or out.startswith(repo + os.sep):
        sys.exit("--out must be outside the repository: audio is never committed")
    cache = os.path.join(out, ".cache", REVISION)
    os.makedirs(cache, exist_ok=True)
    meta = os.path.join(out, "corpus-meta.json")
    if os.path.exists(meta) and json.load(open(meta, encoding="utf-8")).get("revision") != REVISION:
        sys.exit("--out holds audio from another FLEURS revision; use an empty folder")

    tables = {lang: read_tsv(fetch(f"{BASE}/{cfg}/test.tsv", os.path.join(cache, f"{cfg}-test.tsv")))
              for lang, cfg in LANGS.items()}
    if args.select:
        with open(CLIPS, "w", encoding="utf-8") as fh:
            json.dump(select(tables), fh, indent=1)
            fh.write("\n")
    with open(CLIPS, encoding="utf-8") as fh:
        pinned = json.load(fh)
    if pinned["revision"] != REVISION:
        sys.exit("fleurs-clips.json was picked from another revision; rerun with --select")

    manifest = []
    for lang, cfg in LANGS.items():
        by_file = {r["file"]: r for r in tables[lang]}
        wanted = [c["file"] for c in pinned["clips"][lang]]
        lang_dir = os.path.join(out, lang)
        os.makedirs(lang_dir, exist_ok=True)
        missing = [f for f in wanted if not os.path.exists(os.path.join(lang_dir, f))]
        if missing:
            archive = fetch(f"{BASE}/{cfg}/audio/test.tar.gz", os.path.join(cache, f"{cfg}-test.tar.gz"))
            need = set(missing)
            with tarfile.open(archive, "r:gz") as tar:
                for member in tar:
                    name = os.path.basename(member.name)
                    if member.isfile() and name in need:
                        dest = os.path.join(lang_dir, name)
                        with tar.extractfile(member) as src, open(dest + ".part", "wb") as dst:
                            dst.write(src.read())
                        os.replace(dest + ".part", dest)
                        need.discard(name)
            if need:
                sys.exit(f"{cfg}: {len(need)} pinned clips not in the archive")
            if not args.keep_archives:
                os.remove(archive)
        for f in wanted:
            r = by_file[f]
            manifest.append({"file": f"{lang}/{f}", "lang": lang, "bucket": "fleurs",
                             "reference": r["raw"], "reference_normalized": r["normalized"],
                             "clip_id": f"fleurs/{cfg}/{f}", "sentence_id": r["sentence_id"],
                             "gender": r["gender"], "duration_s": round(r["num_samples"] / 16000, 3)})
        print(f"{lang}: {len(wanted)} clips", flush=True)

    with open(os.path.join(out, "manifest.jsonl"), "w", encoding="utf-8") as fh:
        for row in manifest:
            fh.write(json.dumps(row, ensure_ascii=False) + "\n")
    with open(os.path.join(out, "corpus-meta.json"), "w", encoding="utf-8") as fh:
        json.dump({"type": "real", "source": "google/fleurs", "revision": REVISION, "split": "test",
                   "licence": "CC-BY-4.0"}, fh, indent=1)
    print(f"Wrote {len(manifest)} clips to {out}")


if __name__ == "__main__":
    main()
