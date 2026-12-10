"""Scores a speech-bench rows file into one aggregate JSON on stdout.

Run on the host that holds the rows, standard library only:
    python3 -I score.py rows.jsonl [--reference-rows reference.jsonl] [--bootstrap 40000]

Exit 0 prints the aggregate (verdict SCORED or UNACCEPTED). Any integrity
failure exits with a short code and prints nothing else. The output holds no
clip ids, digests, text or paths, so it is the only file that may be shared.
"""
import argparse
import hashlib
import json
import math
import random
import statistics
import sys

SCHEMA = 'speech-bench/rows/v1'


class Invalid(Exception):
    pass


def check(condition, code):
    if not condition:
        raise Invalid(code)


def load(path):
    with open(path, 'rb') as f:
        raw = f.read()
    check(raw.endswith(b'\n'), 'TRUNCATED')
    lines = raw[:-1].split(b'\n')
    check(len(lines) >= 4, 'TRUNCATED')
    rows = [json.loads(line) for line in lines]
    footer = rows[-1]
    body = raw[:len(raw) - len(lines[-1]) - 1]
    check(footer.get('kind') == 'end', 'NO_FOOTER')
    check(footer['sha256_before'] == hashlib.sha256(body).hexdigest(), 'FOOTER_HASH')
    check(footer['lines_before'] == len(rows) - 1, 'FOOTER_LINES')
    return rows[0], rows[1], rows[2:-1], footer


def within(ns, base, tolerance):
    return (1 - tolerance) <= ns / base <= (1 + tolerance)


def geomean(values):
    return math.exp(statistics.fmean(math.log(v) for v in values))


def interval(rng, items, statistic, rounds):
    n = len(items)
    samples = sorted(statistic([items[rng.randrange(n)] for _ in range(n)]) for _ in range(rounds))
    return [samples[int(0.025 * rounds)], samples[min(rounds - 1, int(0.975 * rounds))]]


def quality_interval(rng, per_clip, statistic, rounds):
    groups = {}
    for clip in per_clip.values():
        data = clip['identity']
        groups.setdefault(data[7], []).append((data[2], data[5], data[6]))
    samples = sorted(statistic([g[rng.randrange(len(g))] for g in groups.values() for _ in g])
                     for _ in range(rounds))
    return [samples[int(0.025 * rounds)], samples[min(rounds - 1, int(0.975 * rounds))]]


def score(path, min_accepted, rounds, seed, max_tolerance=0.05, reference=None, require_exact=False,
          development_retry=False):
    header, warmup, pairs, footer = load(path)
    check(header.get('kind') == 'run' and header.get('schema') == SCHEMA, 'HEADER')
    check(warmup.get('kind') == 'warmup' and warmup['rounds'] == header['plan']['warmup'] >= 1, 'WARMUP')
    clips, repeats = header['corpus']['clips'], header['plan']['repeats']
    check(footer['pairs'] == len(pairs) == clips * repeats, 'PAIR_COUNT')
    if development_retry:
        check(clips == 25 and repeats == 2, 'DEVELOPMENT_RETRY_PLAN')
    base, tolerance = header['calibration']['baseline_median_ns'], header['calibration']['tolerance']
    check(base > 0 and 0 < tolerance < 0.5, 'CALIBRATION_HEADER')
    check(tolerance <= max_tolerance, 'TOLERANCE_ABOVE_GATE')

    per_clip = {}
    previous_after = None
    for k, row in enumerate(pairs):
        check(row.get('kind') == 'pair' and row['pair'] == k, 'PAIR_ORDER')
        check(row['repeat'] == k // clips and row['clip'] == k % clips, 'SCHEDULE')
        check(row['own_first'] == ((row['clip'] + row['repeat']) % 2 == 0), 'ARM_ORDER')
        cal = row['calibration_ns']
        check(len(cal) == 3 and all(isinstance(c, int) and c > 0 for c in cal), 'CALIBRATION_VALUES')
        check(previous_after is None or cal[0] == previous_after, 'CALIBRATION_CHAIN')
        previous_after = cal[2]
        check(row['own']['ns'] > 0 and row['ort']['ns'] > 0 and row['samples'] > 0, 'TIME')
        identity = (row['runtime_id'], row['samples'], row['words'], row['own']['digest'], row['ort']['digest'],
                    row['own']['errors'], row['ort']['errors'], row.get('language', ''))
        clip = per_clip.setdefault(row['clip'], {'identity': identity, 'accepted': [], 'first': row})
        check(clip['identity'] == identity, 'STRICT_DIVERGENCE')
        if all(within(c, base, tolerance) for c in cal):
            clip['accepted'].append(row)
    check(len(per_clip) == clips, 'CLIP_COUNT')
    words = sum(c['identity'][2] for c in per_clip.values())
    check(words == header['corpus']['words'] and words > 0, 'WORD_COUNT')

    accepted = sum(len(c['accepted']) for c in per_clip.values())
    uncovered = sum(1 for c in per_clip.values() if not c['accepted'])
    all_cal = [c for row in pairs for c in row['calibration_ns'][1:]] + [pairs[0]['calibration_ns'][0]]
    rng = random.Random(seed)

    quality_rows = [(c['identity'][2], c['identity'][5], c['identity'][6]) for c in per_clip.values()]
    own_errors = sum(r[1] for r in quality_rows)
    ort_errors = sum(r[2] for r in quality_rows)
    deltas = [r[1] - r[2] for r in quality_rows]

    def wer_delta_pp(items):
        w = sum(i[0] for i in items)
        return 100.0 * (sum(i[1] for i in items) - sum(i[2] for i in items)) / w if w else 0.0

    result = {
        'schema': 'speech-bench/score/v1',
        'rows_sha256': hashlib.sha256(open(path, 'rb').read()).hexdigest(),
        'target': header['target'], 'host': header.get('host'), 'threads': header['threads'],
        'plan': header['plan'], 'corpus': {k: header['corpus'].get(k) for k in
                                           ('manifest_sha256', 'references_sha256', 'clips', 'words', 'audio_seconds')},
        'ort': header['ort'], 'own': header['own'], 'load_ms': header.get('load_ms'),
        'placement_parity': (header['own'].get('placement') == 'neutral'
                             and header['ort'].get('placement') == 'os-default'),
        'harness': header.get('harness'),
        'calibration': {
            'baseline_median_ns': base, 'tolerance': tolerance,
            'median_over_baseline': statistics.median(all_cal) / base,
            'min_over_baseline': min(all_cal) / base, 'max_over_baseline': max(all_cal) / base,
            'samples_within': sum(within(c, base, tolerance) for c in all_cal), 'samples': len(all_cal),
        },
        'pairs': {'total': len(pairs), 'accepted': accepted, 'accepted_fraction': accepted / len(pairs),
                  'clips_without_accepted_pair': uncovered, 'min_accepted': min_accepted},
        'quality': {
            'words': words,
            'own': {'errors': own_errors, 'wer_pct': 100.0 * own_errors / words},
            'ort': {'errors': ort_errors, 'wer_pct': 100.0 * ort_errors / words},
            'own_minus_ort_errors': own_errors - ort_errors,
            'own_minus_ort_wer_pp_ci95': quality_interval(rng, per_clip, wer_delta_pp, rounds),
            'bootstrap': 'language-stratified' if all(c['identity'][7] for c in per_clip.values())
                         else 'unstratified-legacy-rows',
            'clips_own_worse': sum(d > 0 for d in deltas), 'clips_own_better': sum(d < 0 for d in deltas),
            'clips_own_worse_by_2_or_more': sum(d >= 2 for d in deltas), 'max_clip_excess_errors': max(deltas),
            'strict_repeats': repeats >= 2,
        },
    }
    if reference is not None:
        check(header['own'].get('math') == 'fast', 'REFERENCE_SELF')
        refh, _, refrows, _ = load(reference)
        score(reference, min_accepted, rounds, seed, max_tolerance)
        check(all(refh['corpus'][k] == header['corpus'][k] for k in ('manifest_sha256', 'references_sha256')),
              'REFERENCE_CORPUS')
        check(refh['own']['math'] == 'reference' and refh['own']['backend'] == 'Scalar', 'REFERENCE_BACKEND')
        check(refh['own']['pack_sha256'] == header['own']['pack_sha256'], 'REFERENCE_MODEL')
        check(refh['target'] == header['target'] and refh['host'] == header['host']
              and refh['threads'] == header['threads'], 'REFERENCE_TARGET')
        check(refh['harness'] == header['harness'] and refh['ort'] == header['ort']
              and refh['own'].get('placement') == header['own'].get('placement'), 'REFERENCE_PROVENANCE')
        comparison = {r['clip']: r for r in refrows if r['repeat'] == 0}
        excess, mismatches = [], 0
        for i, clip in per_clip.items():
            data, r = clip['identity'], comparison[i]
            check((r['runtime_id'], r['samples'], r['words'], r.get('language', '')) ==
                  (data[0], data[1], data[2], data[7]), 'REFERENCE_PAIR')
            excess.append(data[5] - r['own']['errors'])
            mismatches += r['own']['digest'] != data[3]
        ref_errors = sum(r['own']['errors'] for r in comparison.values())
        result['quality'].update(reference_errors=ref_errors, max_clip_excess_vs_reference=max(excess),
                                 clips_over_reference_limit=sum(n > 3 for n in excess),
                                 clips_bit_different_from_reference=mismatches,
                                 exact_reference_required=require_exact,
                                 passes_quality_gate=(own_errors <= ort_errors and max(excess) <= 3
                                                      and repeats >= 2 and refh['plan']['repeats'] >= 2
                                                      and (not require_exact or mismatches == 0)
                                                      and all(c['identity'][7] for c in per_clip.values())))
    def rtf(ns, samples):
        return ns / 1e9 / (samples / 16000.0)

    if development_retry:
        selected = [c['accepted'][0] for c in per_clip.values() if c['accepted']]
        qualified = len(selected) >= 15
        reported = selected if qualified else [c['first'] for c in per_clip.values()]
        own_rtf = [rtf(r['own']['ns'], r['samples']) for r in reported]
        ort_rtf = [rtf(r['ort']['ns'], r['samples']) for r in reported]
        ratios = [b / a for a, b in zip(own_rtf, ort_rtf)]
        result['verdict'] = 'DEVELOPMENT_QUALIFIED' if qualified else 'DEVELOPMENT_UNQUALIFIED'
        result['speed'] = None
        result['beats_ort_and_passes_quality_gate'] = False
        result['development_timing'] = {
            'qualified': qualified,
            'minimum_qualified_clips': 15,
            'qualified_clips': len(selected),
            'first_attempt_qualified': sum(r['repeat'] == 0 for r in selected),
            'rescued_by_one_retry': sum(r['repeat'] == 1 for r in selected),
            'reported_clips': len(reported),
            'sample_policy': 'first bracket-approved attempt per clip' if qualified else
                             'raw first-attempt pairs; no calibration qualification',
            'own_median_rtf': statistics.median(own_rtf),
            'ort_median_rtf': statistics.median(ort_rtf),
            'ort_over_own_median_rtf': statistics.median(ort_rtf) / statistics.median(own_rtf),
            'ort_over_own_geomean': geomean(ratios),
            'own_faster_clips': sum(r > 1 for r in ratios),
            'own_mean_stage_ms_per_clip': [statistics.fmean(r['own']['stage_ns'][i] for r in reported) / 1e6
                                           for i in range(3)],
            'order_cohorts': {label: sum(r['own_first'] == own_first for r in reported)
                              for label, own_first in [('own_first', True), ('ort_first', False)]},
        }
        return result

    scored = accepted / len(pairs) >= min_accepted and uncovered == 0
    result['verdict'] = 'SCORED' if scored else 'UNACCEPTED'
    result['beats_ort_and_passes_quality_gate'] = False
    if not scored:
        result['speed'] = None
        return result

    clip_rows = []
    for c in per_clip.values():
        samples = c['identity'][1]
        own_ns = statistics.median(r['own']['ns'] for r in c['accepted'])
        ort_ns = statistics.median(r['ort']['ns'] for r in c['accepted'])
        stages = [statistics.fmean(r['own']['stage_ns'][i] for r in c['accepted']) for i in range(3)]
        clip_rows.append({'samples': samples, 'own': rtf(own_ns, samples), 'ort': rtf(ort_ns, samples),
                          'own_ns': own_ns, 'ort_ns': ort_ns, 'stages': stages})
    ratios = [r['ort'] / r['own'] for r in clip_rows]
    order = {}
    for first in (True, False):
        values = [rr['ort']['ns'] / rr['own']['ns'] for c in per_clip.values() for rr in c['accepted']
                  if rr['own_first'] == first]
        order['own_first' if first else 'ort_first'] = {'pairs': len(values),
                                                         'geomean_ort_over_own': geomean(values) if values else None}
    audio = sum(r['samples'] for r in clip_rows) / 16000.0
    result['speed'] = {
        'own': {'median_rtf': statistics.median(r['own'] for r in clip_rows),
                'aggregate_rtf': sum(r['own_ns'] for r in clip_rows) / 1e9 / audio,
                'mean_stage_ms_per_clip': [statistics.fmean(r['stages'][i] for r in clip_rows) / 1e6 for i in range(3)]},
        'ort': {'median_rtf': statistics.median(r['ort'] for r in clip_rows),
                'aggregate_rtf': sum(r['ort_ns'] for r in clip_rows) / 1e9 / audio},
        'ort_over_own_median_rtf': statistics.median(r['ort'] for r in clip_rows) /
                                   statistics.median(r['own'] for r in clip_rows),
        'ort_over_own_geomean': geomean(ratios),
        'ort_over_own_geomean_ci95': interval(rng, ratios, geomean, rounds),
        'own_faster_clips': sum(x > 1 for x in ratios), 'clips': len(ratios),
        'order_cohorts': order,
        'clip_time': 'median of accepted repeats per clip and arm; RTF = seconds / audio seconds',
    }
    result['beats_ort_and_passes_quality_gate'] = (
        result['quality'].get('passes_quality_gate', False)
        and result['placement_parity']
        and result['speed']['ort_over_own_median_rtf'] > 1
        and result['speed']['ort_over_own_geomean_ci95'][0] > 1
        and all((v['geomean_ort_over_own'] or 0) > 1 for v in order.values())
    )
    return result


def main():
    p = argparse.ArgumentParser()
    p.add_argument('rows')
    p.add_argument('--min-accepted', type=float, default=0.9)
    p.add_argument('--bootstrap', type=int, default=40000)
    p.add_argument('--seed', type=int, default=4301645)
    p.add_argument('--max-tolerance', type=float, default=0.05)
    p.add_argument('--reference-rows')
    p.add_argument('--require-exact-reference', action='store_true')
    p.add_argument('--development-retry', action='store_true')
    a = p.parse_args()
    if (not (0 < a.min_accepted <= 1 and a.bootstrap >= 1000)
            or (a.require_exact_reference and not a.reference_rows)
            or (a.development_retry and a.reference_rows)):
        sys.exit('ARGUMENTS')
    try:
        result = score(a.rows, a.min_accepted, a.bootstrap, a.seed, a.max_tolerance, a.reference_rows,
                       a.require_exact_reference, a.development_retry)
    except Invalid as e:
        sys.exit(str(e))
    except Exception:
        sys.exit('INVALID_ROWS')
    json.dump(result, sys.stdout, indent=2, allow_nan=False)
    sys.stdout.write('\n')


if __name__ == '__main__':
    main()
