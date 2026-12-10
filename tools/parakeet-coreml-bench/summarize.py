"""Per-bucket latency summary of a parakeet-coreml-bench rows file.

    python3 -I summarize.py rows.jsonl > buckets.json

Standard library only. Verifies the footer hash like score.py, then reports
for each arm slot and encoder bucket (by clip length; clips over 30 s, which
the incumbent chunker splits, are labelled 'multi') the p50/p95 of
PCM-to-final-text time and of the encoder stage, over all timed pairs and
over the pairs whose three calibration samples sit inside the bracket.
Output holds no clip ids, digests or text.
"""
import hashlib
import json
import statistics
import sys

BUCKETS = (4, 10, 15, 30)


def bucket(samples):
    if samples > 30 * 16000:
        return 'multi'
    frames = samples // 160 + 1
    return next(f'{s}s' for s in BUCKETS if frames <= s * 100 + 1)


def pct(values, q):
    values = sorted(values)
    if not values:
        return None
    k = (len(values) - 1) * q
    lo, hi = int(k), min(int(k) + 1, len(values) - 1)
    return values[lo] + (values[hi] - values[lo]) * (k - lo)


def stats(ms):
    return {'n': len(ms), 'p50_ms': pct(ms, 0.5), 'p95_ms': pct(ms, 0.95),
            'mean_ms': statistics.fmean(ms) if ms else None}


def main(path):
    raw = open(path, 'rb').read()
    lines = raw[:-1].split(b'\n')
    rows = [json.loads(line) for line in lines]
    footer = rows[-1]
    body = raw[:len(raw) - len(lines[-1]) - 1]
    if footer.get('kind') != 'end' or footer['sha256_before'] != hashlib.sha256(body).hexdigest():
        sys.exit('FOOTER')
    header, pairs = rows[0], [r for r in rows if r.get('kind') == 'pair']
    base, tol = header['calibration']['baseline_median_ns'], header['calibration']['tolerance']
    out = {'rows_sha256': hashlib.sha256(raw).hexdigest(), 'slots': header['harness'].get('slots'),
           'pairs': len(pairs), 'buckets': {}}
    for subset in ('all', 'bracketed'):
        for row in pairs:
            ok = all((1 - tol) <= c / base <= (1 + tol) for c in row['calibration_ns'])
            if subset == 'bracketed' and not ok:
                continue
            b = out['buckets'].setdefault(bucket(row['samples']), {}).setdefault(subset, {})
            seconds = row['samples'] / 16000
            for slot in ('own', 'ort'):
                arm = b.setdefault(slot, {'total': [], 'encoder': [], 'rtfx': []})
                arm['total'].append(row[slot]['ns'] / 1e6)
                arm['rtfx'].append(seconds / (row[slot]['ns'] / 1e9))
                if 'stage_ns' in row[slot] and row[slot]['stage_ns'][1]:
                    arm['encoder'].append(row[slot]['stage_ns'][1] / 1e6)
    for b in out['buckets'].values():
        for subset in b.values():
            for slot, arm in subset.items():
                subset[slot] = {'total': stats(arm['total']), 'encoder': stats(arm['encoder']),
                                'rtfx_median': pct(arm['rtfx'], 0.5)}
    json.dump(out, sys.stdout, indent=2)
    sys.stdout.write('\n')


if __name__ == '__main__':
    main(sys.argv[1])
