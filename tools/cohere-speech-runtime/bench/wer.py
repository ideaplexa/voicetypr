#!/usr/bin/env python3
"""Corpus WER of a `cohere-bench --include-text` report: wer.py <out.json>.

Words are normalised as scripts/e2e/helpers.mjs does for scripts/rc-check:
lowercase, NFKD, punctuation and symbols become spaces, split on whitespace.
Prints numbers only.
"""
import json
import sys
import unicodedata


def words(text):
    text = unicodedata.normalize("NFKD", text.lower())
    return "".join(" " if unicodedata.category(c)[0] in "PS" else c for c in text).split()


def errors(reference, hypothesis):
    row = list(range(len(hypothesis) + 1))
    for i, expected in enumerate(reference, 1):
        previous, row[0] = row[0], i
        for j, got in enumerate(hypothesis, 1):
            previous, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, previous + (expected != got))
    return row[-1]


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: wer.py <out.json>")
    with open(sys.argv[1], encoding="utf-8") as file:
        clips = json.load(file)["clips"]
    totals = {}
    for clip in clips:
        if clip.get("reference") is None or "hypothesis" not in clip:
            continue
        reference = words(clip["reference"])
        wrong = errors(reference, words(clip["hypothesis"]))
        for key in (clip["language"], "all"):
            total = totals.setdefault(key, [0, 0, 0])
            total[0] += wrong
            total[1] += len(reference)
            total[2] += 1
    if not totals:
        sys.exit("no clip has both texts: add references and run with --include-text")
    print(json.dumps({
        key: {"clips": n, "words": count, "errors": wrong, "wer": round(wrong / max(count, 1), 4)}
        for key, (wrong, count, n) in sorted(totals.items())
    }))


if __name__ == "__main__":
    main()
