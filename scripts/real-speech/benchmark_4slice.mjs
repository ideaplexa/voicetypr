#!/usr/bin/env node
// Unified scorer for Sprint 3's four pre-registered real-speech slices. The
// script never transcribes audio: it ingests run JSONL plus real-speech
// manifests, writes only aggregate scoreboards, and hard-refuses synthetic/TTS
// input. Reports can contain local input paths, so --out must be outside every
// Git worktree.
import { spawnSync } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readFileSync, readlinkSync, realpathSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { editDistance, normalizeWords, pncTokens, rng } from "../perf-harness/score.mjs";

export const EU8_LANGUAGES = Object.freeze(["en", "de", "fr", "es", "it", "pt", "nl", "pl"]);
export const BLUEPRINT_GATES = Object.freeze({
  fleurs_paired_dwer_upper_pp: 0.3,
  domain_absent_term_harm_pp: 0.15,
  mac_fast_5s: { p50_ms: 150, p95_ms: 300 },
  mac_2b_5s: { p50_ms: 450, p95_ms: 800 },
  windows_cpu_5s: { p50_ms: 350, p95_ms: 650 },
  peak_rss_mb: 2560,
  silent_partial_deliveries: 0,
});

const EPSILON = 1e-12;
const LATENCY_SPANS = ["stop_to_text_ms", "text_to_landing_ms", "landing_to_posted_ms", "stop_to_posted_ms"];
const OUTCOME_PASTED = "pasted";

export class BenchmarkInputError extends Error {}

function fail(message) {
  throw new BenchmarkInputError(message);
}

function isObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function csv(value) {
  return String(value ?? "")
    .split(",")
    .map((part) => part.trim())
    .filter(Boolean);
}

function mean(values) {
  if (values.length === 0) return null;
  return values.reduce((sum, value) => sum + value, 0) / values.length;
}

function ratio(numerator, denominator) {
  return denominator === 0 ? null : numerator / denominator;
}

function roundTripKey(row) {
  return `${row.file}\0${row.rep ?? 1}`;
}

function baseLanguage(value) {
  return String(value ?? "").trim().toLowerCase().split(/[-_]/)[0];
}

export function pairOf(row) {
  return `${row.engine}:${row.model}`;
}

export function parsePair(pair) {
  const text = String(pair ?? "").trim();
  const separator = text.indexOf(":");
  if (separator < 1 || separator === text.length - 1) fail(`baseline must be engine:model, got: ${text || "(empty)"}`);
  return { engine: text.slice(0, separator), model: text.slice(separator + 1), pair: text };
}

// Accuracy normalisation is deliberately the same as perf-harness WER:
// lowercase, Unicode NFKD, punctuation and symbols become whitespace. NFKD
// keeps combining marks, so café/cafe and große/grosse remain different while
// case and punctuation do not count. CER uses the same text with whitespace
// collapsed; spaces are characters, as in the usual character error rate.
export function normalizeCharText(text) {
  return String(text ?? "")
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[\p{P}\p{S}]+/gu, " ")
    .replace(/\s+/g, " ")
    .trim();
}

export function normalizeChars(text) {
  return Array.from(normalizeCharText(text));
}

export function scoreAccuracy({ reference, hypothesis }) {
  const refWords = normalizeWords(String(reference ?? ""));
  const hypWords = normalizeWords(String(hypothesis ?? ""));
  const refChars = normalizeChars(reference);
  const hypChars = normalizeChars(hypothesis);
  const wordErrors = editDistance(refWords, hypWords);
  const charErrors = editDistance(refChars, hypChars);
  return {
    ref_words: refWords.length,
    word_errors: wordErrors,
    wer: refWords.length === 0 ? (hypWords.length === 0 ? 0 : 1) : wordErrors / refWords.length,
    ref_chars: refChars.length,
    char_errors: charErrors,
    cer: refChars.length === 0 ? (hypChars.length === 0 ? 0 : 1) : charErrors / refChars.length,
  };
}

// A conservative real-speech invariant: any input path or manifest/run metadata
// that even mentions synthetic/TTS data is poison for accuracy measurement.
// Error messages deliberately do not echo the path or any transcript text.
export function assertRealSpeechPath(path, label = "input") {
  const normalized = String(path ?? "").replaceAll("\\", "/").toLowerCase();
  const ttsSegment = normalized.split("/").some((segment) => {
    if (["tts", "text-to-speech", "text_to_speech"].includes(segment) || segment.includes("texttospeech")) return true;
    return segment.split(/[-_.\s]+/).includes("tts");
  });
  if (normalized.includes("synthetic") || ttsSegment) {
    fail(`${label} is forbidden: synthetic/TTS audio may never be used for accuracy`);
  }
}

function truthyFlag(value) {
  if (value === undefined || value === null || value === false) return false;
  if (typeof value === "number") return value !== 0;
  if (typeof value === "string") return !["", "0", "false", "no"].includes(value.trim().toLowerCase());
  return true;
}

export function assertRealSpeechMetadata(row, label = "input row", depth = 0) {
  if (Array.isArray(row)) {
    if (depth < 20) row.forEach((value) => assertRealSpeechMetadata(value, label, depth + 1));
    return;
  }
  if (!isObject(row) || depth > 20) return;
  const source = typeof row.source === "string" ? row.source.trim().toLowerCase() : "";
  const type = typeof row.type === "string" ? row.type.trim().toLowerCase() : "";
  if (
    truthyFlag(row.synthetic) ||
    truthyFlag(row.tts) ||
    type === "synthetic" ||
    type === "tts" ||
    type === "text-to-speech" ||
    type === "text_to_speech" ||
    source === "tts" ||
    /\btts\b/.test(source) ||
    source.includes("text-to-speech") ||
    source.includes("text_to_speech") || source.includes("texttospeech")
  ) {
    fail(`${label} is forbidden: synthetic/TTS audio may never be used for accuracy`);
  }
  for (const [key, value] of Object.entries(row)) {
    if (["file", "audio", "audio_path", "path", "corpus", "corpus_dir"].includes(key) && typeof value === "string") {
      assertRealSpeechPath(value, label);
    }
    if (isObject(value) || Array.isArray(value)) assertRealSpeechMetadata(value, label, depth + 1);
  }
}

function parseJsonlText(text, label) {
  return text.split(/\r?\n/).flatMap((line, index) => {
    if (!line.trim()) return [];
    let row;
    try {
      row = JSON.parse(line);
    } catch {
      fail(`${label} line ${index + 1} is not valid JSON`);
    }
    if (!isObject(row)) fail(`${label} line ${index + 1} must be a JSON object`);
    assertRealSpeechMetadata(row, `${label} line ${index + 1}`);
    return [row];
  });
}

export function readJsonlRows(path, label = "input JSONL") {
  assertRealSpeechPath(path, label);
  return parseJsonlText(readFileSync(path, "utf8"), label);
}

// Reads either JSONL or a JSON array/object. Object wrappers may carry rows in
// rows, manifest, clips or items; everything else is rejected rather than
// silently dropped.
export function readJsonOrJsonlRows(path, label = "manifest") {
  assertRealSpeechPath(path, label);
  const text = readFileSync(path, "utf8");
  if (/\.jsonl$/i.test(String(path))) return parseJsonlText(text, label);
  const first = text.trimStart().slice(0, 1);
  if (first !== "[" && first !== "{") return parseJsonlText(text, label);
  let data;
  try {
    data = JSON.parse(text);
  } catch (error) {
    if (!/\.json$/i.test(String(path))) return parseJsonlText(text, label);
    fail(`${label} is neither valid JSON nor JSONL: ${error.message}`);
  }
  if (isObject(data)) assertRealSpeechMetadata(data, label);
  const rows = Array.isArray(data) ? data : isObject(data) ? [data.rows, data.manifest, data.clips, data.items].find(Array.isArray) : null;
  if (!rows) fail(`${label} must be a JSON array, JSONL, or an object with rows/manifest/clips/items`);
  return rows.map((row, index) => {
    if (!isObject(row)) fail(`${label} row ${index + 1} must be a JSON object`);
    assertRealSpeechMetadata(row, `${label} row ${index + 1}`);
    return row;
  });
}

function requiredString(row, key, label) {
  if (typeof row[key] !== "string" || row[key].trim().length === 0) fail(`${label} is missing string ${key}`);
  return row[key];
}

export function validateManifestRows(rows, label = "manifest") {
  const files = new Set();
  return rows.map((row, index) => {
    const rowLabel = `${label} row ${index + 1}`;
    if (!isObject(row)) fail(`${rowLabel} must be a JSON object`);
    assertRealSpeechMetadata(row, rowLabel);
    for (const key of ["accent", "style"]) {
      if (row[key] !== undefined && row[key] !== null && typeof row[key] !== "string") fail(`${rowLabel} ${key} must be a string when present`);
    }
    const item = {
      ...row,
      file: requiredString(row, "file", rowLabel),
      lang: requiredString(row, "lang", rowLabel).trim().toLowerCase(),
      reference: requiredString(row, "reference", rowLabel),
      accent: typeof row.accent === "string" && row.accent.trim() ? row.accent.trim() : "unspecified",
      style: typeof row.style === "string" && row.style.trim() ? row.style.trim() : "unspecified",
    };
    if (normalizeWords(item.reference).length === 0) fail(`${rowLabel} reference has no scoreable words`);
    if (files.has(item.file)) fail(`${rowLabel} duplicates a manifest file`);
    files.add(item.file);
    return item;
  });
}

export function loadManifest(path, label = "manifest") {
  return validateManifestRows(readJsonOrJsonlRows(path, label), label);
}

export function loadCorpus(dir, label = "corpus") {
  assertRealSpeechPath(dir, label);
  const metaPath = join(dir, "corpus-meta.json");
  if (existsSync(metaPath)) {
    let meta = {};
    try {
      meta = JSON.parse(readFileSync(metaPath, "utf8"));
    } catch {
      fail(`${label} corpus-meta.json is not valid JSON`);
    }
    if (!isObject(meta)) fail(`${label} corpus-meta.json must be a JSON object`);
    assertRealSpeechMetadata(meta, `${label} corpus-meta.json`);
  }
  return loadManifest(join(dir, "manifest.jsonl"), `${label} manifest`);
}

export function validateRunRows(rows, label = "runs") {
  return rows.map((row, index) => {
    const rowLabel = `${label} line ${index + 1}`;
    if (!isObject(row)) fail(`${rowLabel} must be a JSON object`);
    assertRealSpeechMetadata(row, rowLabel);
    requiredString(row, "engine", rowLabel);
    requiredString(row, "model", rowLabel);
    requiredString(row, "file", rowLabel);
    if (row.text !== undefined && typeof row.text !== "string") fail(`${rowLabel} text must be a string when present`);
    if (row.status !== undefined) requiredString(row, "status", rowLabel);
    if (row.lang !== undefined && (typeof row.lang !== "string" || row.lang.trim().length === 0)) fail(`${rowLabel} lang must be a non-empty string when present`);
    if (row.rep !== undefined && (!Number.isInteger(row.rep) || row.rep < 1)) fail(`${rowLabel} rep must be a positive integer`);
    return {
      ...row,
      ...(row.lang === undefined ? {} : { lang: row.lang.trim().toLowerCase() }),
      rep: row.rep ?? 1,
      status: row.status === undefined ? "OK" : row.status.trim(),
    };
  });
}

export function loadRuns(path, label = "runs") {
  return validateRunRows(readJsonlRows(path, label), label);
}

// The harness log can hold a failed attempt and its retry; keep the last OK.
// A scope distinguishes otherwise identical control and pack treatment rows.
export function latestRuns(rows, scopeOf = () => "") {
  const latest = new Map();
  for (const row of rows) {
    const key = [row.engine, row.model, row.file, row.rep ?? 1, scopeOf(row)].join("\0");
    if (row.status === "OK" || !latest.has(key)) latest.set(key, row);
  }
  return [...latest.values()];
}

// A failed run delivers no text to the user, so it is scored as empty output.
export function scoreRunsAgainstManifest({ runs, manifest, scopeOf = () => "" }) {
  const items = new Map(manifest.map((item) => [item.file, item]));
  const scored = [];
  for (const row of latestRuns(runs, scopeOf)) {
    const item = items.get(row.file);
    if (!item) continue;
    if (row.lang && item.lang && baseLanguage(row.lang) !== baseLanguage(item.lang)) {
      fail("run language does not match the real-speech manifest language");
    }
    const hypothesis = row.status === "OK" ? row.text ?? "" : "";
    scored.push({
      ...row,
      lang: row.lang ?? item.lang,
      reference: item.reference,
      hypothesis,
      ...scoreAccuracy({ reference: item.reference, hypothesis }),
    });
  }
  return scored.toSorted((a, b) =>
    [a.engine, a.model, a.lang, a.file, a.rep].join("\0").localeCompare([b.engine, b.model, b.lang, b.file, b.rep].join("\0")),
  );
}

function aggregateAccuracy(rows, fields) {
  const groups = new Map();
  for (const row of rows) {
    const values = fields.map((field) => row[field] ?? "");
    const key = values.join("\0");
    if (!groups.has(key)) {
      groups.set(key, { values, n: 0, run_errors: 0, word_errors: 0, ref_words: 0, char_errors: 0, ref_chars: 0 });
    }
    const group = groups.get(key);
    group.n += 1;
    if (row.status !== "OK") group.run_errors += 1;
    group.word_errors += row.word_errors;
    group.ref_words += row.ref_words;
    group.char_errors += row.char_errors;
    group.ref_chars += row.ref_chars;
  }
  return [...groups.values()]
    .map((group) => ({
      ...Object.fromEntries(fields.map((field, index) => [field, group.values[index]])),
      n: group.n,
      run_errors: group.run_errors,
      word_errors: group.word_errors,
      ref_words: group.ref_words,
      wer: ratio(group.word_errors, group.ref_words),
      char_errors: group.char_errors,
      ref_chars: group.ref_chars,
      cer: ratio(group.char_errors, group.ref_chars),
    }))
    .toSorted((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)));
}

function quantile(sorted, q) {
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.round(q * (sorted.length - 1))))];
}

function resample(items, next) {
  return Array.from({ length: items.length }, () => items[Math.floor(next() * items.length)]);
}

function werOf(rows) {
  const errors = rows.reduce((sum, row) => sum + row.word_errors, 0);
  const words = rows.reduce((sum, row) => sum + row.ref_words, 0);
  return ratio(errors, words) ?? 0;
}

function cerOf(rows) {
  const errors = rows.reduce((sum, row) => sum + row.char_errors, 0);
  const chars = rows.reduce((sum, row) => sum + row.ref_chars, 0);
  return ratio(errors, chars) ?? 0;
}

function pairedDelta(sample) {
  return werOf(sample.map((pair) => pair.a)) - werOf(sample.map((pair) => pair.b));
}

// Paired percentile bootstrap of candidate minus baseline corpus WER. `pairs`
// contains one clip/repetition unit per entry as {a: candidate, b: baseline}.
// The 95% interval upper bound is the 97.5 percentile, matching the existing
// perf-harness paired bootstrap. Positive values mean the candidate is worse.
export function pairedWerDelta(pairs, { resamples = 2000, seed = 1 } = {}) {
  return pairedWerDeltaGroups([pairs], { resamples, seed });
}

// Macro paired bootstrap: each inner array is one language, resampled
// independently, and each draw averages the language deltas with equal weight.
export function pairedWerDeltaGroups(groups, { resamples = 2000, seed = 1 } = {}) {
  if (!Number.isInteger(resamples) || resamples < 1) fail("bootstrap resamples must be a positive integer");
  const usable = groups.filter((group) => group.length > 0);
  if (usable.length === 0) {
    return { delta: null, ci95_low: null, ci95_upper: null, delta_pp: null, ci95_low_pp: null, ci95_upper_pp: null, resamples };
  }
  const observed = mean(usable.map((group) => pairedDelta(group)));
  const next = rng(seed);
  const draws = [];
  for (let round = 0; round < resamples; round += 1) {
    draws.push(mean(usable.map((group) => pairedDelta(resample(group, next)))));
  }
  draws.sort((a, b) => a - b);
  const low = quantile(draws, 0.025);
  const upper = quantile(draws, 0.975);
  return {
    delta: observed,
    ci95_low: low,
    ci95_upper: upper,
    delta_pp: observed * 100,
    ci95_low_pp: low * 100,
    ci95_upper_pp: upper * 100,
    resamples,
  };
}

function groupBy(rows, keyOf) {
  const groups = new Map();
  for (const row of rows) {
    const key = keyOf(row);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(row);
  }
  return groups;
}

function languageOrder(languages) {
  const rank = new Map(EU8_LANGUAGES.map((lang, index) => [lang, index]));
  return languages.toSorted((a, b) => (rank.get(a) ?? EU8_LANGUAGES.length) - (rank.get(b) ?? EU8_LANGUAGES.length) || a.localeCompare(b));
}

function rowsByUnit(rows) {
  return new Map(rows.map((row) => [roundTripKey(row), row]));
}

function compareFleursPair({ scored, manifest, candidatePair, baselinePair, resamples, seed }) {
  const candidateRows = scored.filter((row) => pairOf(row) === candidatePair);
  const baselineRows = scored.filter((row) => pairOf(row) === baselinePair);
  const languages = languageOrder([...new Set([...candidateRows, ...baselineRows].map((row) => row.lang))]);
  const byLanguage = [];
  const pairedGroups = [];
  let matchedClips = 0;
  for (const lang of languages) {
    const candidate = rowsByUnit(candidateRows.filter((row) => row.lang === lang));
    const baseline = rowsByUnit(baselineRows.filter((row) => row.lang === lang));
    const shared = [...candidate.keys()].filter((key) => baseline.has(key)).toSorted();
    if (shared.length === 0) continue;
    const pairs = shared.map((key) => ({ a: candidate.get(key), b: baseline.get(key) }));
    pairedGroups.push(pairs);
    matchedClips += shared.length;
    const expectedFiles = new Set(manifest.filter((item) => item.lang === lang).map((item) => item.file));
    const coveredFiles = new Map();
    for (const key of shared) {
      const file = candidate.get(key).file;
      if (!coveredFiles.has(file)) coveredFiles.set(file, new Set());
      coveredFiles.get(file).add(candidate.get(key).rep);
    }
    const repetitionCounts = [...coveredFiles.values()].map((reps) => reps.size);
    const clipCoverageComplete = expectedFiles.size > 0 && [...expectedFiles].every((file) => coveredFiles.has(file));
    const repetitionsUniform = new Set(repetitionCounts).size === 1;
    const observed = pairedWerDelta(pairs, { resamples, seed });
    byLanguage.push({
      lang,
      matched_n: shared.length,
      expected_clips: expectedFiles.size,
      covered_clips: coveredFiles.size,
      missing_clips: Math.max(0, expectedFiles.size - coveredFiles.size),
      repetitions_uniform: repetitionsUniform,
      complete_coverage: clipCoverageComplete && repetitionsUniform,
      baseline_wer: werOf(pairs.map((pair) => pair.b)),
      candidate_wer: werOf(pairs.map((pair) => pair.a)),
      baseline_cer: cerOf(pairs.map((pair) => pair.b)),
      candidate_cer: cerOf(pairs.map((pair) => pair.a)),
      ...observed,
    });
  }
  const macro = pairedWerDeltaGroups(pairedGroups, { resamples, seed });
  const covered = new Set(byLanguage.map((row) => row.lang));
  const incomplete = EU8_LANGUAGES.filter((lang) => !byLanguage.some((row) => row.lang === lang && row.complete_coverage));
  return {
    engine: candidateRows[0]?.engine ?? "",
    model: candidateRows[0]?.model ?? "",
    pair: candidatePair,
    baseline: baselinePair,
    matched_clips: matchedClips,
    languages_covered: [...covered],
    missing_eu8_languages: EU8_LANGUAGES.filter((lang) => !covered.has(lang)),
    incomplete_eu8_languages: incomplete,
    complete_eu8: incomplete.length === 0,
    by_language: byLanguage,
    macro,
  };
}

export function scoreFleursSlice({ runs, manifest, baseline = null, resamples = 2000, seed = 1 }) {
  const scoredAll = scoreRunsAgainstManifest({ runs, manifest });
  const ignoredLanguages = [...new Set(scoredAll.map((row) => row.lang).filter((lang) => !EU8_LANGUAGES.includes(lang)))].toSorted();
  const scored = scoredAll.filter((row) => EU8_LANGUAGES.includes(row.lang));
  const rows = aggregateAccuracy(scored, ["engine", "model", "lang"]);
  const pairNames = [...new Set(scored.map(pairOf))].toSorted();
  const macro = pairNames
    .map((pair) => {
      const pairRows = rows.filter((row) => `${row.engine}:${row.model}` === pair);
      const first = scored.find((row) => pairOf(row) === pair) ?? {};
      return {
        engine: first.engine,
        model: first.model,
        pair,
        languages: pairRows.length,
        missing_eu8_languages: EU8_LANGUAGES.filter((lang) => !pairRows.some((row) => row.lang === lang)),
        wer: mean(pairRows.map((row) => row.wer).filter((value) => value !== null)),
        cer: mean(pairRows.map((row) => row.cer).filter((value) => value !== null)),
      };
    })
    .toSorted((a, b) => a.pair.localeCompare(b.pair));
  const comparisons = [];
  let baselinePresent = false;
  if (baseline) {
    parsePair(baseline);
    baselinePresent = pairNames.includes(baseline);
    if (baselinePresent) {
      for (const candidatePair of pairNames.filter((pair) => pair !== baseline)) {
        comparisons.push(compareFleursPair({ scored, manifest, candidatePair, baselinePair: baseline, resamples, seed }));
      }
    }
  }
  return {
    status: "RUN",
    baseline: baseline ?? null,
    baseline_present: baselinePresent,
    ignored_languages: ignoredLanguages,
    rows,
    macro,
    comparisons,
  };
}

export function scoreSpontaneousSlice({ runs, manifest }) {
  const withTags = manifest.map((item) => ({ ...item, accent: item.accent ?? "unspecified", style: item.style ?? "unspecified" }));
  const accents = new Map(withTags.map((item) => [item.file, item.accent]));
  const styles = new Map(withTags.map((item) => [item.file, item.style]));
  const scored = scoreRunsAgainstManifest({ runs, manifest: withTags }).map((row) => ({
    ...row,
    accent: accents.get(row.file) ?? "unspecified",
    style: styles.get(row.file) ?? "unspecified",
  }));
  const rows = aggregateAccuracy(scored, ["engine", "model", "lang", "accent"]);
  const stylesByGroup = new Map();
  for (const row of scored) {
    const key = [row.engine, row.model, row.lang, row.accent].join("\0");
    if (!stylesByGroup.has(key)) stylesByGroup.set(key, new Set());
    stylesByGroup.get(key).add(row.style);
  }
  return {
    status: "RUN",
    rows: rows.map((row) => ({
      ...row,
      styles: [...(stylesByGroup.get([row.engine, row.model, row.lang, row.accent].join("\0")) ?? new Set())].toSorted(),
    })),
  };
}

// Parses the Rust pack catalog rather than duplicating its term lists. The
// arrays in packs.rs are simple string literals; escaped strings are decoded
// through JSON because the subset used there is JSON-compatible.
export function extractDictionaryPacks(source) {
  const arrays = new Map();
  const arrayPattern = /const\s+([A-Z0-9_]+):\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\];/g;
  for (const match of source.matchAll(arrayPattern)) {
    const terms = [];
    for (const item of match[2].matchAll(/"((?:\\.|[^"\\])*)"\s*,/g)) {
      try {
        terms.push(JSON.parse(`"${item[1]}"`));
      } catch {
        terms.push(item[1]);
      }
    }
    arrays.set(match[1], terms);
  }
  const packs = {};
  for (const entry of source.matchAll(/DictionaryPack\s*\{([\s\S]*?)\}/g)) {
    const body = entry[1];
    const id = body.match(/id:\s*"([^"]+)"/)?.[1];
    const name = body.match(/name:\s*"([^"]+)"/)?.[1] ?? id;
    const description = body.match(/description:\s*"([^"]+)"/)?.[1] ?? "";
    const termsName = body.match(/terms:\s*([A-Z0-9_]+)/)?.[1];
    const languageBody = body.match(/languages:\s*&\[([^\]]*)\]/)?.[1] ?? "";
    const languages = [...languageBody.matchAll(/"([^"]+)"/g)].map((item) => item[1]);
    if (!id || !termsName || !arrays.has(termsName)) continue;
    packs[id] = { id, name, description, languages, terms: arrays.get(termsName) };
  }
  if (Object.keys(packs).length === 0) fail("could not extract any dictionary packs from packs.rs");
  return packs;
}

export function loadPackCatalog(path) {
  assertRealSpeechPath(path, "dictionary pack catalog");
  return extractDictionaryPacks(readFileSync(path, "utf8"));
}

function countSubsequence(haystack, needle) {
  if (needle.length === 0 || haystack.length < needle.length) return 0;
  let count = 0;
  for (let i = 0; i + needle.length <= haystack.length; i += 1) {
    let same = true;
    for (let j = 0; j < needle.length; j += 1) {
      if (haystack[i + j] !== needle[j]) {
        same = false;
        break;
      }
    }
    if (same) {
      count += 1;
      i += needle.length - 1;
    }
  }
  return count;
}

function termTokens(text) {
  return pncTokens(String(text ?? "")).map((token) => token.toLowerCase());
}

// Term presence and recall use case-insensitive, punctuation-aware token
// subsequences. Case and typography do not decide lexical recognition, but
// meaningful term characters do: C++, C# and .NET must not collapse into one
// punctuation-stripped token. Umlauts, ß and other diacritics stay significant,
// and multi-word terms must appear as adjacent tokens.
export function termRecall(reference, hypothesis, terms) {
  const refWords = termTokens(reference);
  const hypWords = termTokens(hypothesis);
  let total = 0;
  let hits = 0;
  const details = [];
  for (const term of terms) {
    const tokens = termTokens(term);
    const expected = countSubsequence(refWords, tokens);
    if (expected === 0) continue;
    const found = countSubsequence(hypWords, tokens);
    const correct = Math.min(expected, found);
    total += expected;
    hits += correct;
    details.push({ term, expected, found, correct });
  }
  return { occurrences: total, correct: hits, accuracy: total === 0 ? null : hits / total, details };
}

export function packIdsOf(row) {
  const rawFields = [row.enabled_dictionary_packs, row.dictionary_packs, row.packs, row.pack].filter((value) => value !== undefined && value !== null);
  const list = [];
  for (const raw of rawFields) {
    const values = Array.isArray(raw) ? raw : typeof raw === "string" ? raw.split(",") : null;
    if (!values || values.some((id) => typeof id !== "string")) fail("dictionary pack fields must be a string or an array of strings");
    list.push(...values);
  }
  return [...new Set(list.map((id) => id.trim().toLowerCase()).filter(Boolean))].toSorted();
}

function intersectUnits(controlRows, treatmentRows) {
  const control = rowsByUnit(controlRows);
  const treatment = rowsByUnit(treatmentRows);
  return [...control.keys()]
    .filter((key) => treatment.has(key))
    .toSorted()
    .map((key) => ({ key, control: control.get(key), treatment: treatment.get(key) }));
}

function targetTermStats(units, terms) {
  let occurrences = 0;
  let controlCorrect = 0;
  let treatmentCorrect = 0;
  for (const unit of units) {
    const control = termRecall(unit.control.reference, unit.control.hypothesis, terms);
    const treatment = termRecall(unit.treatment.reference, unit.treatment.hypothesis, terms);
    occurrences += control.occurrences;
    controlCorrect += control.correct;
    treatmentCorrect += treatment.correct;
  }
  const controlAccuracy = ratio(controlCorrect, occurrences);
  const treatmentAccuracy = ratio(treatmentCorrect, occurrences);
  return {
    matched_units: units.length,
    term_occurrences: occurrences,
    baseline_accuracy: controlAccuracy,
    pack_accuracy: treatmentAccuracy,
    error_reduction_pp: controlAccuracy === null || treatmentAccuracy === null ? null : (treatmentAccuracy - controlAccuracy) * 100,
  };
}

function absentWerStats(units) {
  const control = units.map((unit) => unit.control);
  const treatment = units.map((unit) => unit.treatment);
  const controlWer = units.length ? werOf(control) : null;
  const treatmentWer = units.length ? werOf(treatment) : null;
  return {
    matched_units: units.length,
    baseline_wer: controlWer,
    pack_wer: treatmentWer,
    harm_pp: controlWer === null || treatmentWer === null ? null : (treatmentWer - controlWer) * 100,
  };
}


function packAppliesToLanguage(pack, lang) {
  const languages = Array.isArray(pack.languages) ? pack.languages : [];
  if (languages.includes("universal")) return true;
  const base = baseLanguage(lang);
  // pack_matches_language in packs.rs applies packs when the language is
  // unknown rather than silently dropping the user's vocabulary.
  if (!base) return true;
  return languages.includes(base);
}

export function scoreDomainSlice({ runs, manifest, packs = null, catalog }) {
  if (!catalog || Object.keys(catalog).length === 0) fail("slice 3 needs the dictionary pack catalog");
  const discovered = [...new Set(runs.flatMap((row) => packIdsOf(row)))].filter((id) => catalog[id]);
  const packIds = [...new Set((packs && packs.length > 0 ? packs.map((id) => id.trim().toLowerCase()) : discovered).filter(Boolean))];
  const unknown = packIds.filter((id) => !catalog[id]);
  if (unknown.length > 0) fail(`unknown dictionary pack id: ${unknown.join(", ")}`);
  if (packIds.length === 0) {
    return { status: "RUN", packs: [], rows: [] };
  }
  const scopeOf = (row) => packIdsOf(row).join("+");
  const scored = scoreRunsAgainstManifest({ runs, manifest, scopeOf });
  const rows = [];
  for (const pair of [...new Set(scored.map(pairOf))].toSorted()) {
    const pairRows = scored.filter((row) => pairOf(row) === pair);
    const controlRows = pairRows.filter((row) => packIdsOf(row).length === 0);
    for (const packId of packIds) {
      const pack = catalog[packId];
      const treatmentRows = pairRows.filter((row) => packIdsOf(row).includes(packId));
      const referenceHasTerm = new Map();
      for (const item of manifest) {
        referenceHasTerm.set(item.file, termRecall(item.reference, item.reference, pack.terms).occurrences > 0);
      }
      const eligibleFiles = new Set(manifest.filter((item) => packAppliesToLanguage(pack, item.lang)).map((item) => item.file));
      const targetFiles = new Set(manifest.filter((item) => eligibleFiles.has(item.file) && referenceHasTerm.get(item.file)).map((item) => item.file));
      const absentFiles = new Set(manifest.filter((item) => eligibleFiles.has(item.file) && !referenceHasTerm.get(item.file)).map((item) => item.file));
      const targetUnits = intersectUnits(
        controlRows.filter((row) => targetFiles.has(row.file)),
        treatmentRows.filter((row) => targetFiles.has(row.file)),
      );
      const absentUnits = intersectUnits(
        controlRows.filter((row) => absentFiles.has(row.file)),
        treatmentRows.filter((row) => absentFiles.has(row.file)),
      );
      const target = targetTermStats(targetUnits, pack.terms);
      const absent = absentWerStats(absentUnits);
      let harmGate = "NOT-RUN";
      let harmReason = "no matched control/pack utterances without the pack terms";
      if (absent.matched_units > 0 && absent.harm_pp !== null) {
        harmGate = absent.harm_pp <= BLUEPRINT_GATES.domain_absent_term_harm_pp + EPSILON ? "PASS" : "FAIL";
        harmReason = harmGate === "PASS" ? "within the VOIC-47 ceiling" : "over the VOIC-47 ceiling";
      }
      rows.push({
        engine: pairRows[0]?.engine ?? "",
        model: pairRows[0]?.model ?? "",
        pair,
        pack: packId,
        pack_name: pack.name,
        eligible_utterances: eligibleFiles.size,
        target_utterances: targetFiles.size,
        absent_utterances: absentFiles.size,
        target,
        absent,
        harm_gate: harmGate,
        harm_gate_reason: harmReason,
      });
    }
  }
  return { status: "RUN", packs: packIds, rows: rows.toSorted((a, b) => `${a.pair}\0${a.pack}`.localeCompare(`${b.pair}\0${b.pack}`)) };
}

function numberOrNull(value) {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function validateLatencyRows(rows) {
  return rows.map((row, index) => {
    const label = `latency runs line ${index + 1}`;
    if (!isObject(row)) fail(`${label} must be a JSON object`);
    assertRealSpeechMetadata(row, label);
    for (const key of ["platform", "engine", "model", "delivery_outcome"]) requiredString(row, key, label);
    for (const key of ["stop_to_text_ms", "peak_rss_mb", "audio_sec"]) {
      if (numberOrNull(row[key]) === null || row[key] < 0) fail(`${label} needs non-negative numeric ${key}`);
    }
    for (const key of ["text_to_landing_ms", "landing_to_posted_ms", "stop_to_posted_ms"]) {
      if (row[key] !== undefined && row[key] !== null && (numberOrNull(row[key]) === null || row[key] < 0)) {
        fail(`${label} ${key} must be a non-negative number or null`);
      }
    }
    for (const key of ["dropped_text", "silent_partial", "partial_delivery"]) {
      if (row[key] !== undefined && typeof row[key] !== "boolean") fail(`${label} ${key} must be boolean`);
    }
    if (row.dropped_text_count !== undefined && (numberOrNull(row.dropped_text_count) === null || row.dropped_text_count < 0)) {
      fail(`${label} dropped_text_count must be a non-negative number`);
    }
    return { ...row, rep: row.rep ?? 1 };
  });
}

function latencyAnomalies(row) {
  const reasons = [];
  if (row.delivery_outcome !== OUTCOME_PASTED) reasons.push(`delivery_outcome:${row.delivery_outcome}`);
  if (row.dropped_text === true || (row.dropped_text_count ?? 0) > 0 || row.silent_partial === true || row.partial_delivery === true) {
    reasons.push("dropped_text");
  }
  if (row.delivery_outcome === OUTCOME_PASTED) {
    for (const key of ["text_to_landing_ms", "landing_to_posted_ms", "stop_to_posted_ms"]) {
      if (numberOrNull(row[key]) === null) reasons.push(`missing_${key}`);
    }
    if (numberOrNull(row.stop_to_posted_ms) !== null && row.stop_to_posted_ms < row.stop_to_text_ms) reasons.push("non_monotonic_stop_to_posted");
    const stageSum = row.stop_to_text_ms + (row.text_to_landing_ms ?? 0) + (row.landing_to_posted_ms ?? 0);
    if (numberOrNull(row.stop_to_posted_ms) !== null && stageSum > row.stop_to_posted_ms + 0.5) reasons.push("non_monotonic_stages");
  }
  return reasons;
}

export function percentile(values, p) {
  if (values.length === 0) return null;
  const sorted = values.toSorted((a, b) => a - b);
  const index = Math.ceil((p / 100) * sorted.length) - 1;
  return sorted[Math.max(0, Math.min(sorted.length - 1, index))];
}

function latencyStats(values) {
  const numeric = values.filter((value) => numberOrNull(value) !== null);
  return {
    n: numeric.length,
    p50: percentile(numeric, 50),
    p95: percentile(numeric, 95),
    p99: percentile(numeric, 99),
    max: numeric.length ? numeric.reduce((best, value) => Math.max(best, value), numeric[0]) : null,
  };
}

export function latencyGateClass(row) {
  const explicit = String(row.gate_class ?? row.device_class ?? row.class ?? "").trim().toLowerCase();
  if (["mac-fast", "macos-fast", "mac_fast"].includes(explicit)) return "mac-fast";
  if (["mac-2b", "macos-2b", "mac_2b"].includes(explicit)) return "mac-2b";
  if (["windows-cpu", "win-cpu", "windows_cpu"].includes(explicit)) return "windows-cpu";
  if ((row.gate_class !== undefined || row.device_class !== undefined) && explicit) fail(`unknown latency gate class: ${explicit}`);
  const platform = String(row.platform ?? "").toLowerCase();
  const model = String(row.model ?? "").toLowerCase();
  const windows = platform.includes("windows") || /^win(?:32|64)?(?:$|[-_\s])/.test(platform);
  const mac = platform.includes("darwin") || platform.includes("macos") || platform.includes("osx") || platform.includes("os x") || platform === "mac" || platform.startsWith("mac-") || platform.startsWith("mac_");
  // Do not substring-match "win": Darwin itself ends in those letters.
  if (mac) {
    if (platform.includes("fast")) return "mac-fast";
    const platformTwoB = /(?:^|[^a-z0-9])2b(?:[^a-z0-9]|$)/.test(platform);
    const modelTwoB = /(?:^|[^a-z0-9])2b(?:[^a-z0-9]|$)/.test(model) || (model.includes("large-v3") && !model.includes("turbo"));
    return platformTwoB || modelTwoB ? "mac-2b" : "mac-fast";
  }
  if (windows) {
    const accelerator = String(row.accelerator ?? "").toLowerCase();
    const gpu = platform.includes("gpu") || /gpu|cuda|directml|vulkan|metal/.test(accelerator);
    return gpu ? "windows-other" : "windows-cpu";
  }
  return "other";
}

function gateKeyForClass(gateClass) {
  return gateClass === "mac-fast" ? "mac_fast_5s" : gateClass === "mac-2b" ? "mac_2b_5s" : gateClass === "windows-cpu" ? "windows_cpu_5s" : null;
}

function isFiveSecondRow(row) {
  return row.audio_sec >= 4.5 && row.audio_sec < 5.5;
}

export function scoreLatencySlice({ rows }) {
  const validated = validateLatencyRows(rows);
  const anomalies = [];
  const clean = [];
  validated.forEach((row, index) => {
    const reasons = latencyAnomalies(row);
    if (reasons.length > 0) anomalies.push({ row: index + 1, platform: row.platform, engine: row.engine, model: row.model, reasons });
    else clean.push(row);
  });
  const groups = [];
  for (const [key, groupRows] of groupBy(validated, (row) => [row.platform, row.engine, row.model].join("\0"))) {
    const [platform, engine, model] = key.split("\0");
    const cleanRows = groupRows.filter((row) => latencyAnomalies(row).length === 0);
    const gateClass = latencyGateClass(groupRows[0]);
    const fiveSecond = cleanRows.filter(isFiveSecondRow);
    const posted = latencyStats(fiveSecond.map((row) => row.stop_to_posted_ms));
    const gateKey = gateKeyForClass(gateClass);
    const thresholds = gateKey ? BLUEPRINT_GATES[gateKey] : null;
    let verdict = "NOT-RUN";
    let reason = thresholds ? "no clean 5 s posted rows" : "platform/model is outside the pre-registered gate classes";
    if (thresholds && posted.n > 0) {
      verdict = posted.p50 <= thresholds.p50_ms + EPSILON && posted.p95 <= thresholds.p95_ms + EPSILON ? "PASS" : "FAIL";
      reason = verdict === "PASS" ? "within the 5 s latency budget" : "over the 5 s latency budget";
    }
    const metrics = Object.fromEntries(LATENCY_SPANS.map((span) => [span, latencyStats(cleanRows.map((row) => row[span]))]));
    groups.push({
      platform,
      engine,
      model,
      pair: `${engine}:${model}`,
      gate_class: gateClass,
      n_rows: groupRows.length,
      n_clean_posted: cleanRows.length,
      metrics,
      peak_rss_mb: latencyStats(groupRows.map((row) => row.peak_rss_mb)),
      gate_5s: {
        verdict,
        reason,
        n: posted.n,
        p50_ms: posted.p50,
        p95_ms: posted.p95,
        p99_ms: posted.p99,
        thresholds,
      },
    });
  }
  groups.sort((a, b) => `${a.platform}\0${a.pair}`.localeCompare(`${b.platform}\0${b.pair}`));
  const rssValues = validated.map((row) => row.peak_rss_mb);
  return {
    status: "RUN",
    rows: validated.length,
    clean_posted_rows: clean.length,
    anomalies,
    groups,
    peak_rss_mb: rssValues.length ? rssValues.reduce((best, value) => Math.max(best, value), rssValues[0]) : null,
  };
}

function readSpokenPunctuation(path) {
  assertRealSpeechPath(path, "spoken punctuation summary");
  let data;
  try {
    data = JSON.parse(readFileSync(path, "utf8"));
  } catch (error) {
    fail(`spoken punctuation summary is not valid JSON: ${error.message}`);
  }
  if (isObject(data)) assertRealSpeechMetadata(data, "spoken punctuation summary");
  const rows = Array.isArray(data) ? data : isObject(data) ? [data.rows, data.report, data.results].find(Array.isArray) : null;
  if (!rows) fail("spoken punctuation summary must be an array or an object with rows/report/results");
  return rows.map((row, index) => {
    if (!isObject(row)) fail(`spoken punctuation row ${index + 1} must be an object`);
    assertRealSpeechMetadata(row, `spoken punctuation row ${index + 1}`);
    const out = {};
    for (const key of ["engine", "lang", "mode", "recordings", "recall", "precision", "commands_left", "spoken_commands", "wer"]) {
      if (row[key] !== undefined) out[key] = row[key];
    }
    return out;
  });
}

function sliceIsRun(slice) {
  return slice?.status === "RUN";
}

export function notRunSlice(reason) {
  return { status: "NOT-RUN", reason };
}

function notRun(reason) {
  return { verdict: "NOT-RUN", reason, summary: reason };
}

function verdictSummary(verdict, measurement, threshold, note = "") {
  return { verdict, measurement, threshold, summary: `${measurement} vs ${threshold}${note ? ` — ${note}` : ""}` };
}

function fleursGate(slice) {
  if (!sliceIsRun(slice)) return notRun(slice?.reason ?? "slice 1 input flags not supplied");
  if (!slice.baseline) return notRun("--baseline not supplied");
  if (!slice.baseline_present) return notRun("baseline engine pair is absent from the FLEURS runs");
  const comparisons = slice.comparisons.filter((row) => row.macro.delta_pp !== null);
  if (comparisons.length === 0) return notRun("no paired baseline/candidate FLEURS clips");
  const incomplete = comparisons.filter((row) => !row.complete_eu8);
  if (incomplete.length > 0) {
    return notRun(`EU8 coverage incomplete for ${incomplete.map((row) => row.pair).join(", ")}`);
  }
  const worst = Math.max(...comparisons.map((row) => row.macro.ci95_upper_pp));
  const failing = comparisons.filter((row) => row.macro.ci95_upper_pp > BLUEPRINT_GATES.fleurs_paired_dwer_upper_pp + EPSILON);
  const verdict = failing.length ? "FAIL" : "PASS";
  return {
    verdict,
    threshold_pp: BLUEPRINT_GATES.fleurs_paired_dwer_upper_pp,
    worst_ci95_upper_pp: worst,
    comparisons: comparisons.map((row) => ({ pair: row.pair, delta_pp: row.macro.delta_pp, ci95_upper_pp: row.macro.ci95_upper_pp })),
    summary: `${worst.toFixed(2)} pp worst upper bound vs ≤ ${BLUEPRINT_GATES.fleurs_paired_dwer_upper_pp.toFixed(2)} pp`,
  };
}

function domainGate(slice) {
  if (!sliceIsRun(slice)) return notRun(slice?.reason ?? "slice 3 input flags not supplied");
  const rows = slice.rows.filter((row) => row.absent.matched_units > 0);
  if (rows.length === 0) return notRun("no matched control/pack absent-term utterances");
  const unevaluable = slice.rows.filter((row) => row.absent.matched_units === 0);
  if (unevaluable.length > 0) return notRun(`absent-term data missing for ${unevaluable.map((row) => `${row.pair}/${row.pack}`).join(", ")}`);
  const worst = Math.max(...rows.map((row) => row.absent.harm_pp));
  const failing = rows.filter((row) => row.absent.harm_pp > BLUEPRINT_GATES.domain_absent_term_harm_pp + EPSILON);
  const verdict = failing.length ? "FAIL" : "PASS";
  return {
    verdict,
    threshold_pp: BLUEPRINT_GATES.domain_absent_term_harm_pp,
    worst_harm_pp: worst,
    rows: rows.map((row) => ({ pair: row.pair, pack: row.pack, harm_pp: row.absent.harm_pp, verdict: row.harm_gate })),
    summary: `${worst.toFixed(2)} pp worst harm vs ≤ ${BLUEPRINT_GATES.domain_absent_term_harm_pp.toFixed(2)} pp`,
  };
}

function latencyClassGate(slice, gateClass, label) {
  if (!sliceIsRun(slice)) return notRun(slice?.reason ?? "slice 4 input flag not supplied");
  const groups = slice.groups.filter((row) => row.gate_class === gateClass && row.gate_5s.n > 0);
  if (groups.length === 0) return notRun(`no clean 5 s ${label} rows`);
  const key = gateKeyForClass(gateClass);
  const thresholds = BLUEPRINT_GATES[key];
  const failing = groups.filter((row) => row.gate_5s.verdict === "FAIL");
  const verdict = failing.length ? "FAIL" : "PASS";
  const worstP50 = Math.max(...groups.map((row) => row.gate_5s.p50_ms));
  const worstP95 = Math.max(...groups.map((row) => row.gate_5s.p95_ms));
  return {
    verdict,
    thresholds,
    groups: groups.map((row) => ({ platform: row.platform, pair: row.pair, n: row.gate_5s.n, p50_ms: row.gate_5s.p50_ms, p95_ms: row.gate_5s.p95_ms, verdict: row.gate_5s.verdict })),
    summary: `worst p50 ${worstP50.toFixed(1)} ms / p95 ${worstP95.toFixed(1)} ms vs ≤ ${thresholds.p50_ms}/${thresholds.p95_ms} ms`,
  };
}

function peakRssGate(slice) {
  if (!sliceIsRun(slice)) return notRun(slice?.reason ?? "slice 4 input flag not supplied");
  if (slice.peak_rss_mb === null) return notRun("no peak RSS rows");
  const verdict = slice.peak_rss_mb <= BLUEPRINT_GATES.peak_rss_mb + EPSILON ? "PASS" : "FAIL";
  return verdictSummary(verdict, `${slice.peak_rss_mb.toFixed(1)} MB peak`, `≤ ${BLUEPRINT_GATES.peak_rss_mb} MB`);
}

function deliveryGate(slice) {
  if (!sliceIsRun(slice)) return notRun(slice?.reason ?? "slice 4 input flag not supplied");
  const count = slice.anomalies.length;
  const verdict = count === BLUEPRINT_GATES.silent_partial_deliveries ? "PASS" : "FAIL";
  return {
    ...verdictSummary(verdict, `${count} anomalous rows`, "0"),
    anomalies: slice.anomalies.slice(0, 20),
  };
}

export function buildGateVerdicts(slices) {
  const gates = {
    slice1_fleurs_paired_dwer: fleursGate(slices.fleurs),
    slice3_absent_term_harm: domainGate(slices.domain),
    slice4_mac_fast_5s: latencyClassGate(slices.latency, "mac-fast", "Mac fast"),
    slice4_mac_2b_5s: latencyClassGate(slices.latency, "mac-2b", "Mac 2B"),
    slice4_windows_cpu_5s: latencyClassGate(slices.latency, "windows-cpu", "Windows CPU"),
    slice4_peak_rss: peakRssGate(slices.latency),
    slice4_silent_partial_deliveries: deliveryGate(slices.latency),
  };
  const verdicts = Object.values(gates).map((gate) => gate.verdict);
  gates.overall = {
    verdict: verdicts.includes("FAIL") ? "FAIL" : verdicts.includes("PASS") && !verdicts.includes("NOT-RUN") ? "PASS" : "NOT-RUN",
    summary: verdicts.includes("FAIL") ? "at least one gate failed" : verdicts.includes("NOT-RUN") ? "one or more gates were not run" : "all gates passed",
  };
  return gates;
}

export function buildScoreboard({ inputs, slices }) {
  return {
    schema_version: 1,
    generated_at: new Date().toISOString(),
    inputs,
    gate_verdicts: buildGateVerdicts(slices),
    slices,
  };
}

function escapePipe(value) {
  return String(value ?? "").replaceAll("|", "\\|");
}

function cell(value) {
  return escapePipe(String(value ?? "").replace(/\s+/g, " ").trim());
}

function pct(value, digits = 2) {
  return value === null || value === undefined ? "—" : (value * 100).toFixed(digits);
}

function num(value, digits = 1) {
  return value === null || value === undefined ? "—" : Number(value).toFixed(digits);
}

function pp(value, digits = 2) {
  return value === null || value === undefined ? "—" : Number(value).toFixed(digits);
}

function badge(verdict) {
  return `\`${verdict}\``;
}

function sliceStatus(slice) {
  return badge(slice?.status ?? "NOT-RUN");
}

function renderGateTable(lines, gates) {
  lines.push("## Gate verdicts", "");
  lines.push("| gate | verdict | result |");
  lines.push("|---|---|---|");
  for (const [name, gate] of Object.entries(gates)) {
    if (name === "overall") continue;
    lines.push(`| ${name} | ${badge(gate.verdict)} | ${cell(gate.summary ?? gate.reason ?? "")} |`);
  }
  lines.push(`| **overall** | ${badge(gates.overall.verdict)} | ${cell(gates.overall.summary)} |`, "");
}

function renderFleurs(lines, slice) {
  lines.push("## Slice 1 — EU 8 read real speech", "");
  lines.push(`Status: ${sliceStatus(slice)}`, "");
  if (!sliceIsRun(slice)) {
    lines.push(`NOT-RUN — ${slice?.reason ?? "`--fleurs-runs` and `--fleurs-corpus` were not supplied."}`, "");
    return;
  }
  lines.push(`Baseline: ${slice.baseline ?? "NOT-RUN (not supplied)"}`, "");
  lines.push("| engine | lang | n | WER % | CER % | run errors |");
  lines.push("|---|---|---:|---:|---:|---:|");
  for (const row of slice.rows) {
    lines.push(`| ${cell(`${row.engine}:${row.model}`)} | ${cell(row.lang)} | ${row.n} | ${pct(row.wer)} | ${pct(row.cer)} | ${row.run_errors} |`);
  }
  lines.push("", "| engine | languages | macro WER % | macro CER % | missing EU8 |", "|---|---:|---:|---:|---|");
  for (const row of slice.macro) {
    lines.push(`| ${cell(row.pair)} | ${row.languages} | ${pct(row.wer)} | ${pct(row.cer)} | ${cell(row.missing_eu8_languages.join(", ") || "—")} |`);
  }
  lines.push("");
  if (slice.comparisons.length === 0) {
    lines.push("Paired baseline comparison: `NOT-RUN`", "");
    return;
  }
  lines.push("### Paired ΔWER vs baseline", "");
  for (const comparison of slice.comparisons) {
    lines.push(`#### ${cell(comparison.pair)} vs ${cell(comparison.baseline)}`, "");
    lines.push(`Matched clip/repetition units: ${comparison.matched_clips}; EU8 coverage: ${comparison.complete_eu8 ? "complete" : `incomplete (${cell(comparison.incomplete_eu8_languages.join(", "))})`}`, "");
    lines.push("| lang | n | baseline WER % | candidate WER % | baseline CER % | candidate CER % | ΔWER pp | bootstrap 95% upper pp |");
    lines.push("|---|---:|---:|---:|---:|---:|---:|---:|");
    for (const row of comparison.by_language) {
      lines.push(`| ${cell(row.lang)} | ${row.matched_n} | ${pct(row.baseline_wer)} | ${pct(row.candidate_wer)} | ${pct(row.baseline_cer)} | ${pct(row.candidate_cer)} | ${pp(row.delta_pp)} | ${pp(row.ci95_upper_pp)} |`);
    }
    lines.push(`| **macro** | ${comparison.matched_clips} | — | — | — | — | **${pp(comparison.macro.delta_pp)}** | **${pp(comparison.macro.ci95_upper_pp)}** |`, "");
  }
}

function renderSpontaneous(lines, slice) {
  lines.push("## Slice 2 — spontaneous / accented real speech", "");
  lines.push(`Status: ${sliceStatus(slice)}`, "");
  if (!sliceIsRun(slice)) {
    lines.push(`NOT-RUN — ${slice?.reason ?? "`--spontaneous-runs` and `--spontaneous-manifest` were not supplied."}`, "");
    return;
  }
  lines.push("| engine | language | accent | styles | n | WER % | CER % | run errors |");
  lines.push("|---|---|---|---|---:|---:|---:|---:|");
  for (const row of slice.rows) {
    lines.push(`| ${cell(`${row.engine}:${row.model}`)} | ${cell(row.lang)} | ${escapePipe(row.accent)} | ${escapePipe(row.styles.join(", "))} | ${row.n} | ${pct(row.wer)} | ${pct(row.cer)} | ${row.run_errors} |`);
  }
  lines.push("");
}

function renderDomain(lines, slice) {
  lines.push("## Slice 3 — spoken punctuation & industry domain terms", "");
  lines.push(`Status: ${sliceStatus(slice)}`, "");
  if (!sliceIsRun(slice)) {
    lines.push(`NOT-RUN — ${slice?.reason ?? "`--domain-runs` and `--domain-manifest` were not supplied."}`, "");
    return;
  }
  if (slice.domain_terms_status === "NOT-RUN") {
    lines.push(`Domain terms: \`NOT-RUN\` — ${slice.domain_terms_reason ?? "not supplied"}`, "");
  } else {
    lines.push("| engine | pack | target units | term occurrences | baseline term acc % | pack term acc % | error reduction pp | absent units | baseline WER % | pack WER % | absent-term harm pp | gate |");
    lines.push("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|");
    for (const row of slice.rows) {
      lines.push(
        `| ${cell(row.pair)} | ${cell(row.pack)} | ${row.target.matched_units} | ${row.target.term_occurrences} | ${pct(row.target.baseline_accuracy)} | ${pct(row.target.pack_accuracy)} | ${pp(row.target.error_reduction_pp)} | ${row.absent.matched_units} | ${pct(row.absent.baseline_wer)} | ${pct(row.absent.pack_wer)} | ${pp(row.absent.harm_pp)} | ${badge(row.harm_gate)} |`,
      );
    }
    lines.push("");
  }
  if (!slice.spoken_punctuation) {
    lines.push("Spoken punctuation replay: `NOT-RUN` — `--spoken-punct-json` was not supplied.", "");
  } else {
    lines.push("### Spoken punctuation replay", "");
    lines.push("| engine | lang | mode | recordings | recall % | precision % | command words left | WER % |");
    lines.push("|---|---|---|---:|---:|---:|---:|---:|");
    for (const row of slice.spoken_punctuation) {
      lines.push(
        `| ${cell(row.engine)} | ${cell(row.lang)} | ${cell(row.mode)} | ${row.recordings ?? "—"} | ${pct(row.recall)} | ${pct(row.precision)} | ${row.commands_left ?? "—"} of ${row.spoken_commands ?? "—"} | ${pct(row.wer)} |`,
      );
    }
    lines.push("");
  }
}

function renderLatency(lines, slice) {
  lines.push("## Slice 4 — end-to-end stop→posted latency & peak RSS", "");
  lines.push(`Status: ${sliceStatus(slice)}`, "");
  if (!sliceIsRun(slice)) {
    lines.push(`NOT-RUN — ${slice?.reason ?? "`--latency-runs` was not supplied."}`, "");
    return;
  }
  lines.push(`Rows: ${slice.rows}; clean pasted rows: ${slice.clean_posted_rows}; delivery anomalies: ${slice.anomalies.length}; peak RSS: ${num(slice.peak_rss_mb)} MB`, "");
  lines.push("| platform | engine | gate class | rows | clean posted | 5 s n | p50 ms | p95 ms | p99 ms | peak RSS MB | 5 s gate |");
  lines.push("|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|");
  for (const row of slice.groups) {
    lines.push(
      `| ${escapePipe(row.platform)} | ${cell(row.pair)} | ${row.gate_class} | ${row.n_rows} | ${row.n_clean_posted} | ${row.gate_5s.n} | ${num(row.gate_5s.p50_ms)} | ${num(row.gate_5s.p95_ms)} | ${num(row.gate_5s.p99_ms)} | ${num(row.peak_rss_mb.max)} | ${badge(row.gate_5s.verdict)} |`,
    );
  }
  lines.push("");
  lines.push("| platform | engine | span | n | p50 ms | p95 ms | p99 ms |");
  lines.push("|---|---|---|---:|---:|---:|---:|");
  for (const row of slice.groups) {
    for (const span of LATENCY_SPANS) {
      const stats = row.metrics[span];
      lines.push(`| ${escapePipe(row.platform)} | ${cell(row.pair)} | ${span} | ${stats.n} | ${num(stats.p50)} | ${num(stats.p95)} | ${num(stats.p99)} |`);
    }
  }
  lines.push("");
  if (slice.anomalies.length > 0) {
    lines.push("### Delivery anomalies", "");
    lines.push("| run row | platform | engine | reasons |");
    lines.push("|---:|---|---|---|");
    for (const row of slice.anomalies.slice(0, 50)) {
      lines.push(`| ${row.row} | ${escapePipe(row.platform)} | ${cell(`${row.engine}:${row.model}`)} | ${cell(row.reasons.join(", "))} |`);
    }
    lines.push("");
  }
}

export function renderMarkdown(scoreboard) {
  const lines = ["# Unified real-speech benchmark scoreboard", ""];
  lines.push(`Schema version: ${scoreboard.schema_version}`);
  lines.push(`Generated: ${scoreboard.generated_at}`, "");
  renderGateTable(lines, scoreboard.gate_verdicts);
  renderFleurs(lines, scoreboard.slices.fleurs);
  renderSpontaneous(lines, scoreboard.slices.spontaneous);
  renderDomain(lines, scoreboard.slices.domain);
  renderLatency(lines, scoreboard.slices.latency);
  return `${lines.join("\n")}\n`;
}

const VALUE_FLAGS = new Set([
  "fleurs-runs",
  "fleurs-corpus",
  "baseline",
  "spontaneous-runs",
  "spontaneous-manifest",
  "domain-runs",
  "domain-manifest",
  "packs",
  "spoken-punct-json",
  "latency-runs",
  "packs-rs",
  "out",
]);

export function parseArgs(argv) {
  const parsed = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--") continue;
    if (!arg.startsWith("--")) fail(`unexpected argument: ${arg}`);
    const key = arg.slice(2);
    if (key === "help") {
      parsed.help = true;
      continue;
    }
    if (!VALUE_FLAGS.has(key)) fail(`unknown option: --${key}`);
    const next = argv[i + 1];
    if (!next || next.startsWith("--") || next.trim().length === 0) fail(`--${key} needs a value`);
    parsed[key] = next;
    i += 1;
  }
  return parsed;
}

// Fails closed unless Git can prove the destination is outside a worktree.
// Symlinks are followed and a not-yet-created output directory is checked at
// its nearest existing ancestor, so a path inside the repo cannot slip through.
export function assertOutsideGitWorktree(path, spawn = spawnSync) {
  let probe = resolve(path);
  for (let hops = 0; hops < 40 && lstatSync(probe, { throwIfNoEntry: false })?.isSymbolicLink(); hops += 1) {
    probe = resolve(dirname(probe), readlinkSync(probe));
  }
  while (!existsSync(probe) && dirname(probe) !== probe) probe = dirname(probe);
  probe = realpathSync(probe);
  if (!statSync(probe).isDirectory()) probe = dirname(probe);
  const env = { ...process.env, LC_ALL: "C" };
  for (const name of ["GIT_DIR", "GIT_WORK_TREE", "GIT_CEILING_DIRECTORIES"]) delete env[name];
  const git = spawn("git", ["-C", probe, "rev-parse", "--is-inside-work-tree"], { encoding: "utf8", env });
  const stdout = String(git.stdout ?? "");
  const stderr = String(git.stderr ?? "");
  const outside = git.status !== 0 && /not a git repository/i.test(stderr);
  if (git.error || (git.status !== 0 && !outside)) fail("Git could not check that --out is outside every Git worktree");
  if (outside) return;
  if (stdout.trim() === "true") fail("--out must be outside every Git worktree");
  if (stdout.trim() !== "false") fail("Git could not check that --out is outside every Git worktree");
}

function needBoth(args, first, second, sliceName) {
  if (Boolean(args[first]) !== Boolean(args[second])) fail(`${sliceName} needs --${first} and --${second} together`);
  return Boolean(args[first] && args[second]);
}

const USAGE = `Usage: node scripts/real-speech/benchmark_4slice.mjs --out <dir outside git>
  [--fleurs-runs <runs.jsonl> --fleurs-corpus <dir> [--baseline <engine:model>]]
  [--spontaneous-runs <runs.jsonl> --spontaneous-manifest <manifest.jsonl|json>]
  [--domain-runs <runs.jsonl> --domain-manifest <manifest.jsonl|json> [--packs legal-de,legal-en,...] [--packs-rs <packs.rs>]]
  [--spoken-punct-json <score_spoken_punctuation.json>]
  [--latency-runs <runs.jsonl>]`;

export function runBenchmark(argv, { spawn = spawnSync } = {}) {
  const args = parseArgs(argv);
  if (args.help) return { help: USAGE };
  if (!args.out) fail(`missing --out\n${USAGE}`);
  const outDir = resolve(args.out);
  assertOutsideGitWorktree(outDir, spawn);

  const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
  const packsRs = resolve(args["packs-rs"] ?? join(repoRoot, "src-tauri/crates/transcript-text/src/packs.rs"));
  const baseline = args.baseline ? parsePair(args.baseline).pair : null;
  const inputs = {
    out: outDir,
    fleurs_runs: args["fleurs-runs"] ? resolve(args["fleurs-runs"]) : null,
    fleurs_corpus: args["fleurs-corpus"] ? resolve(args["fleurs-corpus"]) : null,
    baseline,
    spontaneous_runs: args["spontaneous-runs"] ? resolve(args["spontaneous-runs"]) : null,
    spontaneous_manifest: args["spontaneous-manifest"] ? resolve(args["spontaneous-manifest"]) : null,
    domain_runs: args["domain-runs"] ? resolve(args["domain-runs"]) : null,
    domain_manifest: args["domain-manifest"] ? resolve(args["domain-manifest"]) : null,
    packs: args.packs ? csv(args.packs) : null,
    spoken_punct_json: args["spoken-punct-json"] ? resolve(args["spoken-punct-json"]) : null,
    latency_runs: args["latency-runs"] ? resolve(args["latency-runs"]) : null,
    packs_rs: packsRs,
  };

  const slices = {
    fleurs: notRunSlice("--fleurs-runs and --fleurs-corpus were not supplied."),
    spontaneous: notRunSlice("--spontaneous-runs and --spontaneous-manifest were not supplied."),
    domain: notRunSlice("--domain-runs and --domain-manifest were not supplied."),
    latency: notRunSlice("--latency-runs was not supplied."),
  };

  const hasFleurs = needBoth(args, "fleurs-runs", "fleurs-corpus", "slice 1");
  if (args.baseline && !hasFleurs) fail("--baseline needs --fleurs-runs and --fleurs-corpus");
  if (hasFleurs) {
    const manifest = loadCorpus(inputs.fleurs_corpus, "FLEURS corpus");
    const runs = loadRuns(inputs.fleurs_runs, "FLEURS runs");
    slices.fleurs = scoreFleursSlice({ runs, manifest, baseline });
  }

  if (needBoth(args, "spontaneous-runs", "spontaneous-manifest", "slice 2")) {
    slices.spontaneous = scoreSpontaneousSlice({
      runs: loadRuns(inputs.spontaneous_runs, "spontaneous runs"),
      manifest: loadManifest(inputs.spontaneous_manifest, "spontaneous manifest"),
    });
  }

  const hasDomain = needBoth(args, "domain-runs", "domain-manifest", "slice 3");
  if ((args.packs || args["packs-rs"]) && !hasDomain) fail("--packs/--packs-rs need --domain-runs and --domain-manifest");
  if (hasDomain || args["spoken-punct-json"]) {
    const spoken = args["spoken-punct-json"] ? readSpokenPunctuation(inputs.spoken_punct_json) : null;
    slices.domain = hasDomain
      ? {
          ...scoreDomainSlice({
            runs: loadRuns(inputs.domain_runs, "domain runs"),
            manifest: loadManifest(inputs.domain_manifest, "domain manifest"),
            packs: inputs.packs,
            catalog: loadPackCatalog(packsRs),
          }),
          domain_terms_status: "RUN",
          spoken_punctuation: spoken,
        }
      : {
          status: "RUN",
          domain_terms_status: "NOT-RUN",
          domain_terms_reason: "--domain-runs and --domain-manifest were not supplied.",
          packs: [],
          rows: [],
          spoken_punctuation: spoken,
        };
  }

  if (args["latency-runs"]) {
    slices.latency = scoreLatencySlice({ rows: readJsonlRows(inputs.latency_runs, "latency runs") });
  }

  const scoreboard = buildScoreboard({ inputs, slices });
  mkdirSync(outDir, { recursive: true });
  const jsonPath = join(outDir, "scoreboard.json");
  const markdownPath = join(outDir, "scoreboard.md");
  writeFileSync(jsonPath, `${JSON.stringify(scoreboard, null, 2)}\n`);
  writeFileSync(markdownPath, renderMarkdown(scoreboard));
  return { scoreboard, jsonPath, markdownPath };
}

export function cli(argv = process.argv.slice(2)) {
  try {
    const result = runBenchmark(argv);
    if (result.help) {
      console.log(result.help);
      return 0;
    }
    console.log(`Wrote ${result.jsonPath}`);
    console.log(`Wrote ${result.markdownPath}`);
    console.log(`Overall gate verdict: ${result.scoreboard.gate_verdicts.overall.verdict}`);
    return 0;
  } catch (error) {
    console.error(error instanceof BenchmarkInputError ? error.message : `benchmark failed: ${error.message}`);
    return 1;
  }
}

const invoked = process.argv[1] ? resolve(process.argv[1]) : "";
if (invoked === fileURLToPath(import.meta.url)) {
  process.exitCode = cli();
}
