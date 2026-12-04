#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";
import {
  normalizeWords,
  pairedComparison,
  rateWithInterval,
  scoreClip,
  wilson,
} from "./perf-harness/score.mjs";
import { renderCleanup, runCleanup } from "./real-speech/cleanup.mjs";

const args = parseArgs(process.argv.slice(2));
const corpusDir = args.corpus ? resolve(args.corpus) : null;
if (!corpusDir) {
  fail(
    "Usage: node scripts/perf-harness.mjs --corpus <dir> (--pairs <engine:model,...> | --engines whisper --models <csv>) [--bin <path>] [--reps 5] [--langs en,de] [--out <dir>] [--score-only] [--cleanup <provider:model,...> [--cleanup-judge <provider:model>]]",
  );
}

const manifestPath = join(corpusDir, "manifest.jsonl");
if (!existsSync(manifestPath)) fail(`Missing manifest: ${manifestPath}`);

const bin = resolve(args.bin || join("src-tauri", "target", "debug", "voicetypr"));
const reps = Number.parseInt(args.reps || "5", 10);
if (!Number.isInteger(reps) || reps < 1) fail("--reps must be a positive integer");

// --pairs runs exactly the listed engine:model pairs; --engines/--models runs
// every engine with every model, which only suits a single engine.
const combos = args.pairs ? parsePairs(args.pairs) : crossProduct(args.engines, args.models);
const langs = args.langs ? new Set(csv(args.langs)) : null;

const outDir = resolve(args.out || process.cwd());
mkdirSync(outDir, { recursive: true });

// Every finished run is appended to runs.jsonl at once, so an interrupted run
// resumes where it stopped and --score-only rebuilds the report from it. Use
// one --out folder per corpus and binary. Failed runs are retried on resume.
const runsPath = join(outDir, "runs.jsonl");
const done = new Map();
for (const row of readRuns(runsPath)) {
  if (row.status === "OK" || !done.has(runKey(row))) done.set(runKey(row), row);
}

const manifest = readManifest(manifestPath, corpusDir).filter((item) => !langs || langs.has(item.lang));
const corpusType = readCorpusType(corpusDir);
const results = [];
const skipped = [];

for (const { engine, model } of combos) {
  let comboSkipped = null;
  for (const item of manifest) {
    for (let rep = 1; rep <= reps; rep += 1) {
      if (comboSkipped) break;
      const key = runKey({ engine, model, file: item.file, rep });
      const previous = done.get(key);
      if (previous && (previous.status === "OK" || args["score-only"])) {
        results.push(previous);
        continue;
      }
      if (args["score-only"]) continue;
      const started = process.hrtime.bigint();
      const run = runCli({ bin, engine, model, item });
      const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
      if (run.skipped) {
        comboSkipped = run.reason;
        skipped.push({
          engine,
          model,
          bucket: "ALL",
          lang: "ALL",
          status: "SKIPPED",
          reason: run.reason,
        });
        break;
      }
      const base = { engine, model, bucket: item.bucket, lang: item.lang, file: item.file, rep, wall_ms: wallMs };
      const row = run.error
        ? { ...base, status: "ERROR", error: run.error }
        : {
            ...base,
            status: "OK",
            text: stripSpeakerLabels(run.payload.text || ""),
            audio_ms: run.payload?.metadata?.audio_duration_ms ?? null,
            // Engine time without model load: Whisper and Parakeet both report an
            // inference span; cloud engines report only the whole request.
            processing_ms: run.payload?.metadata?.timings_ms?.inference ?? run.payload?.metadata?.processing_duration_ms ?? null,
            timings_ms: extractTimings(run.payload),
          };
      appendFileSync(runsPath, `${JSON.stringify(row)}\n`);
      results.push(row);
    }
    if (comboSkipped) break;
  }
}

const scored = results.map((row) => scoreRow(row, manifest));
const report = buildReport({ corpusType, corpusDir, bin, reps, results: scored, skipped });
if (args.cleanup) {
  report.cleanup = runCleanup({ bin, corpusDir, outDir, rows: results, pairs: csv(args.cleanup), judge: args["cleanup-judge"] });
}
const markdown = renderMarkdown(report) + (report.cleanup ? renderCleanup(report.cleanup) : "");
writeFileSync(join(outDir, "perf-report.json"), `${JSON.stringify(report, null, 2)}\n`);
writeFileSync(join(outDir, "perf-report.md"), markdown);

console.log(markdown);
console.log(`Wrote ${join(outDir, "perf-report.json")}`);
console.log(`Wrote ${join(outDir, "perf-report.md")}`);

function runKey(row) {
  return [row.engine, row.model, row.file, row.rep].join("\0");
}

// A run killed mid-write leaves a torn last line: it is cut from the file
// (and rerun) before anything new is appended behind it.
function readRuns(path) {
  if (!existsSync(path)) return [];
  const content = readFileSync(path, "utf8");
  const lines = content.split(/\r?\n/).filter((line) => line.trim().length > 0);
  const rows = [];
  for (const [index, line] of lines.entries()) {
    try {
      rows.push(JSON.parse(line));
    } catch (error) {
      if (index !== lines.length - 1) throw error;
    }
  }
  if (rows.length < lines.length || (content.length > 0 && !content.endsWith("\n"))) {
    writeFileSync(path, rows.map((row) => `${JSON.stringify(row)}\n`).join(""));
  }
  return rows;
}

// A failed run delivers no text to the user, so it is scored as an empty output.
function scoreRow(row, items) {
  const item = items.find((candidate) => candidate.file === row.file);
  const hypothesis = row.status === "OK" ? row.text : "";
  return {
    ...row,
    reference: item.reference,
    audio_ms: row.audio_ms ?? (item.duration_s ? item.duration_s * 1000 : null),
    ...scoreClip({ reference: item.reference, hypothesis, lang: row.lang }),
    last_word_present: lastWordPresent(item.reference, hypothesis),
  };
}

function parsePairs(value) {
  const pairs = csv(value).map((pair) => {
    const separator = pair.indexOf(":");
    const engine = pair.slice(0, separator).trim();
    const model = pair.slice(separator + 1).trim();
    if (separator < 1 || model.length === 0) fail(`--pairs entry must be engine:model, got: ${pair}`);
    return { engine, model };
  });
  if (pairs.length === 0) fail("--pairs must contain at least one engine:model");
  return pairs.toSorted(compareRows);
}

function crossProduct(enginesArg, modelsArg) {
  const engines = csv(enginesArg || "whisper");
  const models = csv(modelsArg || "");
  if (engines.length === 0) fail("--engines must contain at least one engine");
  if (models.length === 0) fail("--models must contain at least one model");
  return engines.toSorted().flatMap((engine) => models.toSorted().map((model) => ({ engine, model })));
}

// Cloud file transcription labels speakers ("Speaker 1: ..."); the label is
// formatting, not recognized speech, so it must not count as word errors.
function stripSpeakerLabels(text) {
  return text.replace(/^Speaker \d+: /gm, "");
}

function parseArgs(argv) {
  const parsed = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--") continue;
    if (!arg.startsWith("--")) fail(`Unexpected argument: ${arg}`);
    const key = arg.slice(2);
    const next = argv[i + 1];
    if (!next || next.startsWith("--")) parsed[key] = "true";
    else {
      parsed[key] = next;
      i += 1;
    }
  }
  return parsed;
}

function csv(value) {
  return value
    .split(",")
    .map((part) => part.trim())
    .filter(Boolean);
}

function readManifest(path, baseDir) {
  return readFileSync(path, "utf8")
    .split(/\r?\n/)
    .filter((line) => line.trim().length > 0)
    .map((line, index) => {
      const row = JSON.parse(line);
      for (const key of ["file", "lang", "reference", "bucket"]) {
        if (typeof row[key] !== "string" || row[key].length === 0) {
          fail(`manifest line ${index + 1} missing string ${key}`);
        }
      }
      const audioPath = isAbsolute(row.file) ? row.file : join(baseDir, row.file);
      return { ...row, audioPath };
    })
    .toSorted((a, b) =>
      `${a.lang}\0${a.bucket}\0${a.file}`.localeCompare(`${b.lang}\0${b.bucket}\0${b.file}`),
    );
}

function readCorpusType(baseDir) {
  const metaPath = join(baseDir, "corpus-meta.json");
  if (!existsSync(metaPath)) return "real";
  try {
    const meta = JSON.parse(readFileSync(metaPath, "utf8"));
    return meta.type === "synthetic" ? "synthetic" : "real";
  } catch {
    return "real";
  }
}

function runCli({ bin, engine, model, item }) {
  const run = spawnSync(
    bin,
    [
      "transcribe",
      "--file",
      item.audioPath,
      "--engine",
      engine,
      "--model",
      model,
      "--language",
      item.lang,
      "--json",
    ],
    { encoding: "utf8", maxBuffer: 1024 * 1024 * 64 },
  );
  const combined = `${run.stdout || ""}\n${run.stderr || ""}`;
  if (run.error) return { error: run.error.message };
  if (run.status !== 0) {
    if (isMissingModel(combined)) return { skipped: true, reason: firstLine(combined) };
    return { error: firstLine(combined) || `CLI exited ${run.status}` };
  }
  try {
    return { payload: JSON.parse(run.stdout) };
  } catch (error) {
    return { error: `Failed to parse CLI JSON: ${error.message}` };
  }
}

function isMissingModel(text) {
  return /not downloaded|not installed|model .*not found|failed to load model|no such file|unknown .*model/i.test(text);
}

function firstLine(text) {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean) || "";
}

function extractTimings(payload) {
  const timings = payload?.metadata?.timings_ms;
  return timings && typeof timings === "object" && !Array.isArray(timings) ? timings : {};
}

function lastWordPresent(reference, hypothesis) {
  const ref = normalizeWords(reference);
  if (ref.length === 0) return true;
  const last = ref.at(-1);
  return normalizeWords(hypothesis).slice(-10).includes(last);
}

function percentile(values, p) {
  if (values.length === 0) return null;
  const sorted = values.toSorted((a, b) => a - b);
  const index = Math.ceil((p / 100) * sorted.length) - 1;
  return sorted[Math.max(0, Math.min(sorted.length - 1, index))];
}

function avg(values) {
  if (values.length === 0) return null;
  return values.reduce((sum, value) => sum + value, 0) / values.length;
}

function buildReport({ corpusType, corpusDir, bin, reps, results, skipped }) {
  const ok = results.filter((row) => row.status === "OK");
  return {
    corpus_type: corpusType,
    corpus_dir: corpusDir,
    bin,
    reps,
    skipped: skipped.toSorted(compareRows),
    timing_summary: timingSummary(ok),
    wer_by_language: werByLanguage(results),
    best_by_language: bestByLanguage(results),
    flagged: results
      .filter((row) => row.empty || row.wrong_language || row.phantom.length > 0 || row.wer >= 0.5)
      .map((row) => ({
        engine: row.engine,
        model: row.model,
        lang: row.lang,
        file: row.file,
        rep: row.rep,
        status: row.status,
        wer: row.wer,
        empty: row.empty,
        wrong_language: row.wrong_language,
        phantom: row.phantom,
        text: row.text ?? "",
        reference: row.reference,
      }))
      .toSorted(compareRows),
    runs: results.toSorted(compareRows),
  };
}

function timingSummary(rows) {
  const groups = new Map();
  for (const row of rows) {
    for (const [span, value] of Object.entries(row.timings_ms || {})) {
      if (typeof value !== "number") continue;
      const key = `${row.engine}\0${row.model}\0${row.bucket}\0${span}`;
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(value);
    }
  }
  return [...groups.entries()]
    .map(([key, values]) => {
      const [engine, model, bucket, span] = key.split("\0");
      return {
        engine,
        model,
        bucket,
        span,
        n: values.length,
        p50: percentile(values, 50),
        p95: percentile(values, 95),
      };
    })
    .toSorted(compareRows);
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

function sumOf(rows, field) {
  let total = 0;
  for (const row of rows) {
    if (typeof row[field] !== "number") return null;
    total += row[field];
  }
  return total;
}

function werByLanguage(rows) {
  return [...groupBy(rows, (row) => `${row.engine}\0${row.model}\0${row.lang}`).entries()]
    .map(([key, group]) => {
      const [engine, model, lang] = key.split("\0");
      const ok = group.filter((row) => row.status === "OK");
      const audio = sumOf(ok, "audio_ms");
      const processing = sumOf(ok, "processing_ms");
      const wall = sumOf(ok, "wall_ms");
      return {
        engine,
        model,
        lang,
        n: group.length,
        errors: group.length - ok.length,
        wer: avg(group.map((row) => row.wer)),
        corpus_wer: rateWithInterval(group, "word_errors", "ref_words"),
        pnc_wer: rateWithInterval(group, "pnc_errors", "ref_pnc_tokens"),
        wrong_language: wilson(group.filter((row) => row.wrong_language).length, group.length),
        empty: group.filter((row) => row.empty).length,
        phantom: group.filter((row) => row.phantom.length > 0).length,
        rtf: audio && processing !== null ? processing / audio : null,
        wall_rtf: audio && wall !== null ? wall / audio : null,
        exact_rate: avg(group.map((row) => (row.wer === 0 ? 1 : 0))),
        last_word_pass_rate: avg(group.map((row) => (row.last_word_present ? 1 : 0))),
      };
    })
    .toSorted(compareRows);
}

// Ranks engines per language on the clips every engine ran (matched n), with
// a paired bootstrap of the winner against the runner-up on those clips. The
// winner is picked from the same data, so treat the share as indicative.
function bestByLanguage(rows) {
  const out = [];
  const clipKey = (r) => `${r.file}\0${r.rep}`;
  for (const [lang, group] of groupBy(rows, (row) => row.lang)) {
    const byEngine = [...groupBy(group, (row) => `${row.engine}:${row.model}`).entries()];
    const shared = byEngine
      .map(([, list]) => new Set(list.map(clipKey)))
      .reduce((a, b) => new Set([...a].filter((key) => b.has(key))));
    if (shared.size === 0) continue;
    const engines = byEngine
      .map(([name, list]) => {
        const matched = new Map(list.filter((r) => shared.has(clipKey(r))).map((r) => [clipKey(r), r]));
        return { name, matched, wer: rateWithInterval([...matched.values()], "word_errors", "ref_words", { resamples: 1 }).value };
      })
      .toSorted((a, b) => a.wer - b.wer);
    const [best, second] = engines;
    const row = {
      lang,
      matched_n: shared.size,
      best: best.name,
      best_wer: best.wer,
      runner_up: second?.name ?? null,
      runner_up_wer: second?.wer ?? null,
    };
    if (second) {
      const pairs = [...shared].map((key) => ({ a: best.matched.get(key), b: second.matched.get(key) }));
      Object.assign(row, pairedComparison(pairs, "word_errors", "ref_words"));
    }
    out.push(row);
  }
  return out.toSorted((a, b) => a.lang.localeCompare(b.lang));
}

function compareRows(a, b) {
  return JSON.stringify(a).localeCompare(JSON.stringify(b));
}

function grid(lines, title, rows, cell) {
  const engines = [...new Set(rows.map((row) => `${row.engine}:${row.model}`))].toSorted();
  const languages = [...new Set(rows.map((row) => row.lang))].toSorted();
  lines.push(`## ${title}`, "");
  lines.push(`| lang | ${engines.join(" | ")} |`);
  lines.push(`|---|${engines.map(() => "---:").join("|")}|`);
  for (const lang of languages) {
    const cells = engines.map((name) => {
      const row = rows.find((r) => r.lang === lang && `${r.engine}:${r.model}` === name);
      return row ? cell(row) : "";
    });
    lines.push(`| ${lang} | ${cells.join(" | ")} |`);
  }
  lines.push("");
}

function pct(value) {
  return value === null || value === undefined ? "" : (value * 100).toFixed(1);
}

function interval(stat) {
  return stat.value === null ? "" : `${pct(stat.value)} (${pct(stat.low)}–${pct(stat.high)})`;
}

function renderMarkdown(report) {
  const lines = [];
  lines.push("# Voicetypr Perf Report", "");
  lines.push(`Corpus type: ${report.corpus_type}`);
  lines.push(`Corpus dir: ${report.corpus_dir}`);
  lines.push(`Binary: ${report.bin}`);
  lines.push(`Reps: ${report.reps}`, "");

  const rows = report.wer_by_language;
  grid(lines, "Word error rate % (95% interval)", rows, (row) => interval(row.corpus_wer));
  grid(lines, "Error rate % with case and punctuation (95% interval)", rows, (row) => interval(row.pnc_wer));
  grid(lines, "Wrong-language flags (clips)", rows, (row) => `${Math.round(row.wrong_language.value * row.n)}/${row.n}`);
  grid(lines, "Empty outputs / phantom flags / run errors", rows, (row) => `${row.empty} / ${row.phantom} / ${row.errors}`);
  grid(lines, "Real-time factor (engine time / audio; wall incl. CLI start)", rows, (row) =>
    `${fmt(row.rtf)} / ${fmt(row.wall_rtf)}`,
  );

  lines.push("## Best engine per language", "");
  lines.push("| lang | matched clips | best | WER % | runner-up | WER % | resamples where best wins % | runner-up minus best, 95% (points) |");
  lines.push("|---|---:|---|---:|---|---:|---:|---:|");
  for (const row of report.best_by_language) {
    const share = row.a_better_share === undefined ? "" : pct(row.a_better_share);
    const diff = row.diff_low === undefined ? "" : `${pct(row.diff_low)} to ${pct(row.diff_high)}`;
    lines.push(
      `| ${row.lang} | ${row.matched_n} | ${row.best} | ${pct(row.best_wer)} | ${row.runner_up ?? ""} | ${pct(row.runner_up_wer)} | ${share} | ${diff} |`,
    );
  }
  lines.push("");

  lines.push("## Timing Summary", "");
  lines.push("| engine | model | bucket | span | n | p50 ms | p95 ms |");
  lines.push("|---|---|---|---|---:|---:|---:|");
  for (const row of report.timing_summary) {
    lines.push(`| ${row.engine} | ${row.model} | ${row.bucket} | ${row.span} | ${row.n} | ${fmt(row.p50)} | ${fmt(row.p95)} |`);
  }
  for (const row of report.skipped) {
    lines.push(`| ${row.engine} | ${row.model} | ${row.bucket} | SKIPPED | 0 |  | ${escapePipe(row.reason)} |`);
  }
  lines.push("");

  lines.push("## WER By Language", "");
  lines.push("| engine | model | lang | n | mean per-clip WER | exact | last-word pass |");
  lines.push("|---|---|---|---:|---:|---:|---:|");
  for (const row of rows) {
    lines.push(
      `| ${row.engine} | ${row.model} | ${row.lang} | ${row.n} | ${fmt(row.wer)} | ${fmt(row.exact_rate)} | ${fmt(row.last_word_pass_rate)} |`,
    );
  }
  for (const row of report.skipped) {
    lines.push(`| ${row.engine} | ${row.model} | ${row.lang} | 0 | SKIPPED |  | ${escapePipe(row.reason)} |`);
  }
  lines.push("");

  if (report.flagged.length > 0) {
    lines.push("## Flagged clips (check each by hand)", "");
    lines.push("| engine | model | lang | file | WER | flags |");
    lines.push("|---|---|---|---|---:|---|");
    for (const row of report.flagged) {
      const flags = [
        row.status === "ERROR" ? "run error" : null,
        row.empty ? "empty" : null,
        row.wrong_language ? `looks ${row.wrong_language}` : null,
        ...row.phantom,
        row.wer >= 0.5 ? "WER 50%+" : null,
      ].filter(Boolean);
      lines.push(
        `| ${row.engine} | ${row.model} | ${row.lang} | ${escapePipe(row.file)} | ${fmt(row.wer)} | ${escapePipe(flags.join(", "))} |`,
      );
    }
    lines.push("");
  }

  const errors = report.runs.filter((row) => row.status === "ERROR");
  if (errors.length > 0) {
    lines.push("## Run Errors", "");
    lines.push("| engine | model | lang | bucket | file | rep | error |");
    lines.push("|---|---|---|---|---|---:|---|");
    for (const row of errors) {
      lines.push(
        `| ${row.engine} | ${row.model} | ${row.lang} | ${row.bucket} | ${escapePipe(row.file)} | ${row.rep} | ${escapePipe(row.error)} |`,
      );
    }
    lines.push("");
  }
  return `${lines.join("\n")}\n`;
}

function fmt(value) {
  return value === null || value === undefined ? "" : Number(value).toFixed(3);
}

function escapePipe(value) {
  return String(value || "").replaceAll("|", "\\|");
}

function fail(message) {
  console.error(message);
  process.exit(1);
}
