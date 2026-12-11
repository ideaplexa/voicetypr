# speech-bench: paired ORT / own CPU benchmark

Measures the own Parakeet runtime against the incumbent stock ONNX Runtime on
the same machine, the same clips and the same thread budget, interleaved, with
a calibration workload around every timed leg. Built for the ARM runners
(`ubuntu-24.04-arm`, `windows-11-arm`, macOS Apple Silicon); also builds on
x86-64. Not part of the app.

It writes **no audio, transcript, reference, path or key** anywhere: stdout and
stderr carry exit codes, `done/total` counters and aggregates; the rows file
carries digests, counts and nanoseconds. Only `score.py`'s output is meant to
leave the machine.

## What one run does

1. Verifies every input by SHA-256 before use: router manifest, references,
   each clip's PCM (`pcm-f32le-16000-mono-v1\0` + samples, as VOIC-41), the
   stock ORT library for this target, the three int8 ONNX files of the
   incumbent package, the own model, and the frozen calibration baseline
   (which must have been frozen on the same OS, arch, CPU name, logical CPU
   count and thread count).
2. Loads ORT (`parakeet-rs 0.3.8`, `ort 2.0.0-rc.13` load-dynamic, CPU EP,
   level-3 graph optimisation, intra-op threads = `--threads` (the caller
   thread is one of them), `inter = 1`), then the own engine. The engine must
   report exactly `--threads` workers (else 3020), and the CPUs this process
   may use must not change across loads and the run (else 3019).
3. Warmup: `--warmup` untimed rounds of both arms on clip 0, alternating order.
4. `--repeats` passes over the corpus in manifest order. Each pair is
   `calibration, first leg, calibration, second leg, calibration`; the closing
   calibration opens the next pair. `own_first = (clip + repeat) % 2 == 0`, so
   orders are balanced across the corpus and alternate per clip across repeats.
5. Both arms get identical F32 slices cut by the incumbent
   `src-tauri/src/parakeet/onnx/chunking.rs`, compiled in through `#[path]`
   (SHA-256 of the file as checked out is in the header; CRLF checkouts
   differ). A leg's time covers all its chunks.
6. Strict: every leg's digest must equal that clip's first digest for the same
   arm (own: tokens, all nine step fields with margins as F32 bits, text; ORT:
   text and word timestamps as bits). Any difference stops the run (3015/3016).
7. Word errors per leg are computed in process with the VOIC-41 `score_pair.py`
   normalisation (NFKC, lowercase, punctuation/symbols to spaces, apostrophes
   dropped; `tests/norm_vectors.json` pins parity with CPython, Unicode 15.0).
8. The rows file is created new and owner-only (Unix), ends with a footer
   holding the SHA-256 of every earlier byte. A file without it is unscored.

## Acceptance and scoring

`python3 -I score.py rows.jsonl [--reference-rows reference.jsonl] [--min-accepted 0.9] [--bootstrap 40000]`
re-checks integrity (footer hash, schedule, order rule, calibration chain,
strict identity per clip, word total) and prints one JSON:

- A pair is **accepted** when all three of its calibrations are within
  `±tolerance` (default 5%) of the frozen baseline median. Verdict `SCORED`
  needs accepted pairs ≥ `--min-accepted` of all pairs and at least one
  accepted pair per clip; otherwise `UNACCEPTED` and no speed block. A run
  recorded with a tolerance wider than `--max-tolerance` is refused.
- Speed (accepted pairs only): per clip and arm the median of its repeats; RTF
  = seconds / audio seconds; median RTF per arm, aggregate RTF, the ratio of
  medians, geometric mean of per-clip ORT/own ratios with a seeded clip
  bootstrap 95% CI, own-faster clip count, both order cohorts separately, own
  stage means.
- Quality uses all clips regardless of timing acceptance. It reports errors and WER,
  paired language-stratified 95% clip bootstrap in percentage points, and the per-clip
  tail. Pass `--reference-rows` from the same host, pack, corpus and thread count with
  `--own-math reference --own-backend scalar`. A quality pass needs at least two
  identical repeats per clip in both runs, own errors no greater than ORT, and
  no clip more than three errors worse than REFERENCE. Do not select candidates
  or ORT tuning parameters using the acceptance corpus.
  For exact arithmetic candidates, also pass `--require-exact-reference` to
  reject any per-clip difference in tokens, steps, margins or text. For an
  equal-placement speed claim, run both own math modes with `--own-placement neutral`;
  the performance-placement default remains a separately labelled diagnostic.
  A win requires a median RTF advantage, a paired geomean interval above one,
  and both first-arm cohorts above one.

A `SCORED` ratio is evidence for that runner class only. Hosted runners are
shared VMs: report ratios with the calibration spread beside them. Runs under
QEMU or any emulator are correctness only; their timing means nothing.

For exactly 25 development clips and two opposite-order sweeps, `score.py
ROWS --development-retry` selects the first bracket-qualified pair per clip.
It reports at most one retry per clip. If fewer than 15 clips qualify, it
reports raw first-attempt ratios as `DEVELOPMENT_UNQUALIFIED`; these must not
be used as acceptance evidence. The option never changes quality scoring and
combines with `--reference-rows`, whose rows must follow the same 25-clip plan.

## Runbook

Provisioning (artifacts, runners, workflow) is outside this tool. Inputs must
come from immutable, hash-checked sources; never cache raw PCM or references.

```sh
# 0. Build (see "Own engines"), then per runner:
speech-bench calibrate --threads N --out baseline.json        # prints baseline_sha256
speech-bench run --threads N \
  --manifest router.jsonl --manifest-sha256 <sha> \
  --references truth.jsonl --references-sha256 <sha> \
  --ort-lib <stock library> --ort-models <dir: exactly the 3 package files> \
  --baseline baseline.json --baseline-sha256 <sha> \
  --out rows.jsonl \
  --own-engine <engine> --own-model <file> [engine options] \
  [--warmup 2] [--repeats 3] [--tolerance 0.05] \
  [--ort-spin default|on|off] [--ort-dynamic-block-base K]
python3 -I score.py rows.jsonl > score.json                    # share only this
```

Freeze the baseline on the same VM right before the run, with nothing else
running; a baseline from another VM is refused unless the fingerprint matches,
and then its median may still differ. `--threads` is 1 to 10 (one to ten performance cores): 4 on 4-vCPU runners,
2 on 3-core Apple Silicon runners; the research runtime accepts only 1, 2, 4
or 8.
Delete rows and inputs with the VM.

### Stock ONNX Runtime v1.28.0 pins

Official `microsoft/onnxruntime` release `v1.28.0` (tag commit `da9b5e364c46…`;
every library's build info reports `git-commit-id=da9b5e364c`, `git-branch=HEAD`).
The harness accepts only the library for its own target:

| Target | Archive (SHA-256) | Library (SHA-256) |
| --- | --- | --- |
| linux aarch64 | `onnxruntime-linux-aarch64-1.28.0.tgz` `e15ff8b5…e8f0bb` | `libonnxruntime.so.1.28.0` `f1ec1a08…0f9ec7` |
| macOS arm64 | `onnxruntime-osx-arm64-1.28.0.tgz` `1268b359…50d3d8` | `libonnxruntime.1.28.0.dylib` `dc19bbcb…a97b6d` |
| Windows arm64 | `onnxruntime-win-arm64-1.28.0.zip` `cbe45474…dd369ad` | `onnxruntime.dll` `10234232…c186` |
| linux x86-64 | `onnxruntime-linux-x64-1.28.0.tgz` `a3e1b79d…8d6407` | `libonnxruntime.so.1.28.0` `1461ef7c…4bab` |

Full digests are in `src/ort_arm.rs` (`PINS`). The ONNX package is the app's V3
int8 package (`MODEL_FILES`, same digests as `src-tauri/.../download.rs`) or Parakeet
Ultra's int8 package (`ULTRA_MODEL_FILES`); the header names which (`ort.model`), and a
run whose own model is not the same model exits 3001. ORT text is scored with
parakeet-rs's `<unk>` removed, as the app delivers it (voicetypr#368); the own
runtime's unknown surface `⁇` is punctuation to the scorer.

## Own engines

| Binary | `--own-engine` | Inputs | Notes |
| --- | --- | --- | --- |
| `speech-bench` (feature `product-w7`) | `compact-w7` | compact W7 file (`COMPACT_W7_SHA`) | Shipping x86 AVX2/FMA pilot; fails closed (3013) on ARM. |
| `speech-bench` (feature `product-w8`) | `rowq8` | derived W8 bench pack, V3 or Ultra (`ROWQ8_PACKS`; header `own.model`), `--own-math reference\|fast` (required), `--own-backend auto\|scalar\|neon\|neon-dotprod\|neon-i8mm`, `--own-f32 neon\|sme2\|auto` (FAST dense f32 GEMMs; default `neon`; `sme2` fails closed without FEAT_SME2), `--own-i8 neon\|sme2\|auto` (FAST int8 GEMMs, exact integer dots so bits match every tier; default `neon`, `auto` stays on NEON; `sme2` fails closed without FEAT_SME2) | x86 builds run REFERENCE only. |
| `speech-bench-research-w8` | (n/a) | `--own-policy w8-affine-l17\|rowq8`, `--own-model` RowQ8 GGUF `c909799d…`, `--own-affine` table `29ce76f7…`, `--own-layer17` F32 GGUF `3cace5a1…`, `--own-math reference\|fast`, `--own-backend auto\|scalar\|neon-dotprod\|avx2` | Research runtime 0bbb75a, pre-seam baseline. |

The research wrapper refuses to start if any `VT_*` variable is set (the
research crate reads `VT_V7_*`/`VT_BENCH_*` switches). Its labels say exactly
what ran: `policy`, `affine_kernel` (on ARM the research crate has only the
scalar affine tile: `scalar`), resolved `backend`, and `math`. In 0bbb75a FAST
math exists only on x86-64 AVX2/FMA; on ARM `--own-math fast` exits 3013.

```sh
cd tools/speech-bench && cargo build --release --locked --features product-w8
cd tools/speech-bench-research-w8 && ./fetch-research.sh && cargo build --release --locked
```

Peak memory of the research `w8-affine-l17` load is several GB (906 MB GGUF,
537 MB table, layer 17 from the 2.5 GB F32 GGUF, plus the ORT sessions, 1.6 GiB process RSS in the earlier Mac spike).

## Exit codes

| Code | Meaning | Code | Meaning |
| --- | --- | --- | --- |
| 3001 | arguments | 3010 | ORT package missing, extra file or hash |
| 3002 | manifest read/format/hash | 3011 | ORT inference |
| 3003 | references format/hash/join | 3012 | own model hash/load |
| 3004 | audio read/format | 3013 | own backend or math unsupported here |
| 3005 | PCM digest | 3014 | own inference |
| 3006 | output exists or write failed | 3015 | own repeat differs (strict) |
| 3007 | baseline hash/schema/host/threads | 3016 | ORT repeat differs (strict) |
| 3008 | calibration checksum | 3017 | `VT_*` variable set (research) |
| 3009 | ORT library pin/build | 3018 | panic |
| 3019 | `--threads` above available CPUs, or CPU set changed | 3020 | own engine runs a different worker count |

## Limits

- The calibration workload is integer SIMD in L1 on `--threads` threads: it
  tracks clock, contention and throttling, not memory bandwidth.
- On Windows the rows file uses the directory's inherited ACL, not owner-only.
- The harness cannot tell real speech from synthetic audio; the pinned
  manifest is the guard. Accuracy claims need a real-speech corpus.
