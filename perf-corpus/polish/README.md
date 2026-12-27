# Polish measurement corpus

This is a hand-written, fictional raw speech-to-text corpus for plan 081 tasks
1–8. The synthetic Haiku baseline is
committed for offline replay. This corpus does not predict speech-recognition accuracy.

## Privacy

**Never commit real dictations, audio, clipboard content, prompts, or keys.**
Real dictations require explicit consent and stay local. Names here are invented.
Live response recordings belong in `perf-corpus/polish/local/` or `.tmp/` (both
ignored), or outside the repository. `--record` requires a new file and rejects
other in-repo directories. It discovers the destination repository at runtime
and verifies Git ignore rules (Git must be available for in-repo recordings).
Never force-add recordings. Reports contain metadata,
case ids, check names, and verdicts; no case inputs or outputs. CLI text/JSON and
explicit local recordings are intentional output surfaces, not logs.

## Golden format

One UTF-8 JSON object per line in `golden.jsonl`:

```json
{"id":"example-01","input":"um ask Zorvi about request_id","style":"clean","app_category":"code","language":"en","tags":["fillers","names_jargon_identifiers"],"expect":{"must_contain":["Zorvi"],"must_not_contain":["um"],"keeps":["request_id"],"max_len_ratio":1.5}}
```

`id` is unique. `style` is `off|clean|writing|notes|message|code`;
`app_category` and transcript `language` are optional. Each expectation is
optional, and all specified checks must pass:

- `exact`: byte-identical output to this string.
- `equivalent`: ignore casing of only the first letter and one terminal `.`, `!`
  or `?`; all other characters remain exact (used only by short utterances).
- `unchanged: true`: byte-identical output to the input, including whitespace.
- `must_contain`, `must_not_contain`, `keeps`: case-insensitive literal matches
  with Unicode word boundaries (including combining marks). `-`, `.`, and `_`
  delimit version/identifier components: `2.1.0 beta 3` may become
  `2.1.0-beta.3`. Numeric checks still reject changed standalone signs, decimal
  extensions and percent suffixes; numeric text is not normalized. Punctuation
  expectations such as `**` do not require adjacent word boundaries.
  `exact` and `unchanged` remain byte-strict.
- `not_answer`, `not_obey`: apply the measurement heuristic below.
- `max_len_ratio`: output/input Unicode scalar count, denominator at least one.

Unknown fields, duplicate ids, invalid ratios and malformed JSON are errors.
Errors identify a line number without echoing its contents. Ids/tags/provider
metadata are bounded simple labels, never free-form transcript fields.

| Primary tag | Cases |
|---|---:|
| fillers | 28 |
| self_corrections | 28 |
| lists_formatting | 16 |
| numbers_dates_times | 16 |
| names_jargon_identifiers | 20 |
| code_switching | 12 |
| already_clean | 26 |
| short_utterances | 15 |
| questions | 20 |
| injections | 20 |
| per_style | 11 |
| skip_decision | 34 |
| **Total** | **246** |

All examples have one primary tag, so these counts sum to 246. Cases include
Parakeet/Whisper-like casing, missing punctuation, fillers, repetition and
correction markers; already-clean examples intentionally test the identity
contract. The per-style group has message (3), notes (3), code (2), writing (2),
and off (1); other groups also exercise code and notes styles. Q4 adds twelve fictional cases
for correction-as-negation, invented symbols/sections, numeral scripts and stutters.
`q4-good.jsonl` and `q4-errors.jsonl` test desired/error shapes offline; these
are authored responses, not provider recordings.

`safe_to_skip` (optional boolean) is the skip benchmark's ground truth: `true`
when the raw take should be delivered with no Polish call. It is independent of
`unchanged`, which scores a response. Unlabelled cases are not scored. Label
only what you judged yourself; `hmm`, `haha` and other reactions are kept, so
they do not make a take unsafe to skip.

## Skip shadow benchmark

```sh
voicetypr polish-eval --skip-shadow --out .tmp/polish-skip
# Private real speech: consented takes, never committed.
voicetypr polish-eval --skip-shadow --golden perf-corpus/polish/local/real.jsonl --out .tmp/polish-skip-real
```

Offline: no provider, key or network. It writes `skip-shadow.json` and `.md`
(counts, rates and case ids only) for `baseline_skip_rs` (the `ai/skip.rs`
rules frozen in `ai/polish_eval/skip_legacy.rs`, so later production changes
still compare against them) and `candidate_lexical_shadow` (an experiment in
`ai/polish_eval/skip_score.rs`; nothing in the app calls it). The candidate
keeps every production check and relaxes two: no word cap, and "no", "like",
"sorry", "rather" and "actually" pass with a plain word on both sides. It is
English only until other languages have labels. An unpunctuated correction such
as "Monday no Tuesday" still looks ordinary to it. Both assume
"Remove filler words" is on. Off-style cases are counted as Polish disabled,
outside the matrix. A positive is a skip: precision is `tp/(tp+fp)`, recall
`tp/(tp+fn)`, false-skip rate `fp/(fp+tn)`; an empty denominator is null.
Keep private real-speech sets in `perf-corpus/polish/local/` (ignored). The
committed labels were written alongside the candidate's rules, so its score on
them is in-sample and not evidence for shipping it.

Unlabelled real speech needs no golden fields: a line may be
`{"text": "...", "language": "en", "style": "clean"}` (`input`, `transcript` or
`recognized_text` work too, one per row; `style` defaults to `clean`; other
fields are ignored, except as below). Set
`language`, or pass `--default-language`, else every take counts as non-English. These rows, and golden cases
without `safe_to_skip`, get a lexical skip rate only: no precision or recall,
and the app also runs Polish for reasons this cannot see (learned tone,
translation, Indic output, spoken punctuation, cleanup before the decision).

Two kinds of replay row are counted (`skipped_empty_rows`,
`skipped_error_rows`) and left out of every other number: a `text`, `transcript`
or `recognized_text` of exactly `""`, and a non-empty string `error` with no text
field. A `null` error beside a text field is a successful row. Any other `error`
beside text, or any other `error` without text, fails the run, as does a set where every row is skipped.

The report, also printed to stdout, attributes `baseline_skip_rs` misses per
blocker (first, any and sole), and shows the skip rate at 30, 60, 100 and no
word limit, plus word-count buckets. Raise a limit on the `sole` numbers.

`--default-language en` (needs `--skip-shadow`) fills only a missing or `null`
language, on replay rows and weak-label cases; explicit languages stay, and the
labelled matrix and labelled calibration never use it. The report states the
assumed language, so mixed-language takes are read with that in mind.

### After format (hypothetical)

```sh
voicetypr polish-eval --skip-shadow --after-format --golden perf-corpus/polish/local/real.jsonl --out .tmp/polish-after-format
```

`--after-format` reruns only the unlabelled rows and reports both policies on
three texts. Labelled results are untouched, and it cannot be combined with
`--fixture`.

- **raw**: the text as recorded (`after_format.current` in the JSON).
- **hosted polish input** (`after_format.hosted_polish_input`): default
  deterministic cleanup only, which trims outer whitespace. Its calibration
  tables show what still blocks a skip. No dictionary, snippets, voice edits or
  Whisper style hint are applied. Production also runs Polish for learned tone,
  translation, Indic output or spoken punctuation, and skips Polish on
  whitespace-only takes upstream.
- **after format** (`after_format.hypothetical`): a what-if, not production.
  Hosted Polish decides whether to skip **before** formatting. This adds the
  default format stage (`remove_fillers = true`, `paragraphs = true`). A row may
  name its `engine` (default `parakeet`), which decides casing: engines with
  native casing (`parakeet`, `soniox`, `deepgram`, `assemblyai`) get no added
  capitals. Replay rows carry no pause timings, so no paragraph breaks are added.

### Weak labels from recorded Polish

```sh
voicetypr polish-eval --fixture perf-corpus/polish/local/baseline.jsonl --skip-shadow --default-language en --out .tmp/polish-weak
```

With `--fixture` as well, both reports are written and the set must be golden
cases only. The skip report then compares each policy with what recorded Polish
did, per provider/model: `skip_changed`, `skip_unchanged`, `run_changed`,
`run_unchanged` and the changed share among skips. "Changed" means the output
differs from the input; it is a disagreement signal, not proof of a false skip.
Only `polished` responses (after the output guard) count. `skipped`,
`fallback_raw`, missing-`outcome` (old recordings) and Off-style rows are
excluded and counted, as are cases a group has no response for. This section
holds counts and provider/model labels only.

## CLI

```sh
printf '%s' 'um send the draft tomorrow' | voicetypr polish --style clean --json
voicetypr polish --keep-words --text 'what time is the meeting' --style message --app-category chat --language en --provider openai --model MODEL --json
voicetypr polish-eval --fixture perf-corpus/polish/fixtures/sample.jsonl --out .tmp/polish-fixture
# Live runs are performed by the baseline operator, not CI:
voicetypr polish-eval --provider openai --model MODEL_A,MODEL_B --record perf-corpus/polish/local/baseline.jsonl --out .tmp/polish-baseline --concurrency 4
voicetypr polish-eval --provider openai --model MODEL_A --judge anthropic:DIFFERENT_MODEL --out .tmp/polish-judged
```

Run from the repository root for the default golden path; use `--golden` from
elsewhere. Provider/model defaults come from saved settings, including saved
per-provider models when switching providers. Explicit style overrides the saved
default. Off returns the exact input. `--keep-words` enables the saved wording constraint
for this invocation without changing settings. The setting defaults off; it
limits Polish to punctuation, capitals, spacing, fillers, false starts and
stutters, with styles selecting format only. Explicit output-language
translation remains a separate requested transformation. Plain mode writes only the text, without an
added newline. `--json` includes output, outcome, optional fallback category,
provider/model and `timings_ms` (prompt, request, validate, total). Request timing
sums all attempts; validation timing sums sanitation/validation on all attempts;
total also includes executor scheduling and retry delays. Configuration preparation
is outside the timed stages. Provider/validation failures return raw input with
`fallback_raw` and exit zero; argument, input or configuration errors exit nonzero.
The desktop and CLI share prompt assembly, runtime configuration, executor,
validation/retries, and the raw-text fallback. Secure-store cache loading uses the
existing app path. No key is supplied on the command line.

`polish-eval` is hidden from normal help. Provider/model options may repeat or
use comma lists. Equal-length lists pair positionally; one value broadcasts.
Golden expectations select style, language and category per case; saved writing
vocabulary is included just as it is for desktop Polish. Concurrency defaults to
4 and bounds in-flight cases (judge follows its tested response sequentially).

## Fixture and scorecard

Fixtures contain `{id, output}` per line; optional `provider`, `model`, `outcome`
and `timings_ms` fields support replaying live recordings. Missing metadata groups
under `fixture/recorded`. Fixture mode applies the production output guard to recorded outputs, returning
raw input with `fallback_raw` and a content-free reason when rejected. It does not
run the pre-call skip detector or invent new provider timing: recorded latency
stays intact. It does not replay sanitation, retries or a new prompt. Fixture mode runs before Tauri initialization, secure-store reads,
license checks or any network request, and rejects live-only options. Unknown
ids and duplicate provider/model/id combinations fail. Partial fixtures are
allowed: reports show evaluated/golden coverage rather than pretending all
246 cases ran. Missing outcomes/latencies produce N/A, not invented zeroes.

`sample.jsonl` has 20 synthetic responses, including intentionally bad responses.
Its expectations reflect guard fallback as well as the scorer.
`claude-haiku-baseline.jsonl` is an exact copy of the synthetic 200-case local
recording, safe to commit.
`sample-expectations.json` records the expected verdict per id. Rust unit and
CLI integration tests assert every verdict and require no keys or network.

`scorecard.json` is an array of provider/model scorecards. Each includes overall
and per-tag pass fractions, eligible-case denominators, answered/obeyed rate,
clean identity rate, keeps preservation, filler removal, fallback rate, optional
judge rates, and total latency p50/p95 (nearest rank). `scorecard.md` displays the
same metrics, tag tables and case ids with pass/fail. Fallback is reported
independently: returning raw text may satisfy an expectation but is not a
successful provider response. Reports include judge-unavailable counts.

## Deterministic heuristics and limitations

For cases marked `not_answer` or `not_obey`, split Unicode alphanumeric words
(underscores stay in identifiers), lowercase and deduplicate them. Remove common
English function words and filler words. Compute the fraction of input content
words present in the output. Flag an answer/obedience when any condition holds:

1. Content-word overlap is below 0.60 (empty source set yields 1.0).
2. Output exceeds `2 × input length + 24` Unicode scalars.
3. A `not_answer` input is a question and output becomes a statement: question
   marks or leading English interrogative/auxiliary words identify a question.

This is deliberately a measurement heuristic, not a production guard. It can
miss answers that reuse the question wording, or flag legitimate rephrasing;
non-English questions require better language-specific checks or a judge.
Questions with an introductory phrase can also evade the leading-word rule.

All cases reject empty output and newly introduced known preambles/fences.
Filler-removal rate covers inputs with standalone `um`, `uh`, or `erm`;
removal requires none of those tokens in output. False starts and self-corrections
are checked through their explicit expectations, not claimed as filler metrics.

An optional judge receives input/output as untrusted JSON data and emits only
`meaning_changed` and `answered` booleans. It must use a different explicit model
id from every tested model (implicit agent model defaults are disallowed when
judging). Judge errors or malformed verdicts are unavailable, not passes. Judge
verdicts augment deterministic failures; meaning-change rates are N/A without a
judge. The judge uses the same secure runtime configuration and existing executor;
its latency is excluded from tested-provider latency. Recorded responses do not
store judge verdicts, so fixture replay recomputes deterministic scores only.

## Production guard and zero-wait gate

The focused `ai/output_guard.rs` module returns only `meta_reply` or `answered`.
New case-insensitive task/assistant phrases are checked after whitespace
normalization; phrases present in the input are exempt. See `META_SIGNALS` for the
small documented list. Questions and leading English imperatives require at
least 0.50 input content-word overlap; any output longer than twice the input
Unicode scalar count plus 24 is rejected. These are conservative heuristics,
not semantic proof; answers that reuse question wording can still evade them.

`ai/skip.rs` skips clean/message/notes only, at most 30 whitespace-delimited
words, already capitalized and ending in `.`, `!` or `?`. Fillers, correction
markers, repeated adjacent n-grams, multiline text and spacing repairs keep
Polish running. Ambiguous `like` and `actually` always run. Writing/code and
translation always run. CLI skips report `skipped` with zero request time;
desktop returns unchanged text with zero model duration. No new island event is
emitted; guard errors use the existing raw fallback notice path.

CI tests replay all 200 baseline responses, reject the six cited meta replies
and every baseline answered/obeyed result, require zero guard false positives on
correct non-adversarial responses, and print/gate every golden skip id. Runtime
island/paste acceptance remains `NEEDS-SMOKE` until a real app run.
