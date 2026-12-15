#!/usr/bin/env node
// Builds the committed replay fixture from a perf-harness FLEURS run, so any
// PR can score text-only stages (cleanup guard, spoken punctuation) on real
// engine output without audio, models or keys.
//
//   node scripts/real-speech/build_replay_fixture.mjs --runs <out>/runs.jsonl \
//     --corpus <dir>/fleurs --out perf-corpus/real-speech/fleurs-replay.jsonl
//
// Only FLEURS (CC-BY-4.0) goes in: never med-dictate, whose licence is
// evaluation-only. Only engines that run on the device go in by default
// (--engines whisper,parakeet): cloud providers' terms limit what their output
// may be used for, so a cloud column needs that cleared first. Repetition 1
// of every listed engine must be present for every clip.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((pairs, arg, i, all) => {
    if (arg.startsWith("--")) pairs.push([arg.slice(2), all[i + 1]]);
    return pairs;
  }, []),
);
const engines = new Set((args.engines || "whisper,parakeet").split(","));
for (const key of ["runs", "corpus", "out"]) {
  if (!args[key]) {
    console.error("Usage: build_replay_fixture.mjs --runs <runs.jsonl> --corpus <fleurs dir> --out <fixture.jsonl>");
    process.exit(1);
  }
}

const here = dirname(fileURLToPath(import.meta.url));
const clips = JSON.parse(readFileSync(join(here, "fleurs-clips.json"), "utf8"));
const sentenceOf = new Map();
for (const [lang, list] of Object.entries(clips.clips)) {
  for (const clip of list) sentenceOf.set(`${lang}/${clip.file}`, clip.sentence_id);
}

const jsonl = (path) =>
  readFileSync(path, "utf8")
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line));

const corpus = resolve(args.corpus);
const meta = JSON.parse(readFileSync(join(corpus, "corpus-meta.json"), "utf8"));
if (meta.revision !== clips.revision) {
  console.error("Corpus revision differs from fleurs-clips.json");
  process.exit(1);
}

const rows = new Map();
for (const item of jsonl(join(corpus, "manifest.jsonl"))) {
  const sentence = sentenceOf.get(item.file);
  if (!sentence) continue;
  rows.set(item.file, { id: `${item.lang}/${sentence}`, lang: item.lang, reference: item.reference, outputs: {} });
}
const pairs = new Set();
for (const run of jsonl(resolve(args.runs))) {
  if (!engines.has(run.engine) || run.rep !== 1 || run.status !== "OK") continue;
  const row = rows.get(run.file);
  if (!row) fail(`Run for a clip outside the pinned corpus: ${run.file}`);
  if (run.lang !== row.lang) fail(`Run language differs from the corpus for ${run.file}`);
  const pair = `${run.engine}:${run.model}`;
  if (pair in row.outputs && row.outputs[pair] !== run.text) fail(`Two different outputs for ${pair} on ${run.file}`);
  row.outputs[pair] = run.text;
  pairs.add(pair);
}
for (const [file, row] of rows) {
  const missing = [...pairs].filter((pair) => !(pair in row.outputs));
  if (missing.length > 0) fail(`${file} has no output from ${missing.join(", ")}`);
}

const ordered = [...rows.values()]
  .map((row) => ({ ...row, outputs: Object.fromEntries(Object.entries(row.outputs).toSorted(([a], [b]) => a.localeCompare(b))) }))
  .toSorted((a, b) => a.id.localeCompare(b.id, "en", { numeric: true }));
function fail(message) {
  console.error(message);
  process.exit(1);
}

writeFileSync(resolve(args.out), ordered.map((row) => JSON.stringify(row)).join("\n") + "\n");
console.log(`Wrote ${ordered.length} sentences from ${[...pairs].toSorted().join(", ")}`);
