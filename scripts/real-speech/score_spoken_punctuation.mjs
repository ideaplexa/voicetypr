#!/usr/bin/env node
// Spoken-punctuation check on corti/med-dictate: scores the harness's runs on
// that corpus twice, as the CLI returned it and after replaying the app's own
// spoken-punctuation stage on that text (tools/spoken-punctuation-cli, the
// same Rust file the app runs when the setting is on). This is a post-hoc
// replay: in the app the stage runs earlier, on the cleaned engine text.
//
//   node scripts/real-speech/score_spoken_punctuation.mjs --corpus <med-dictate dir> \
//     --runs <harness out>/runs.jsonl --tool <path to spoken-punctuation-cli> [--out report.json]
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { commandWordsLeft, editDistance, markAgreement, normalizeWords } from "../perf-harness/score.mjs";

const args = {};
for (let i = 2; i < process.argv.length; i += 2) args[process.argv[i].replace(/^--/, "")] = process.argv[i + 1];
for (const key of ["corpus", "runs", "tool"]) if (!args[key]) throw new Error("missing --" + key);

const readJsonl = (path) =>
  readFileSync(path, "utf8")
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line));
const manifest = new Map(readJsonl(join(args.corpus, "manifest.jsonl")).map((row) => [row.file, row]));
// The harness log can hold a failed attempt and its retry; keep the last OK.
const latest = new Map();
for (const row of readJsonl(args.runs).filter((r) => manifest.has(r.file))) {
  const key = [row.engine, row.model, row.file, row.rep].join("\0");
  if (row.status === "OK" || !latest.has(key)) latest.set(key, row);
}
const runs = [...latest.values()];

const input = runs.map((row) => JSON.stringify({ text: row.status === "OK" ? row.text : "", lang: row.lang })).join("\n");
const tool = spawnSync(args.tool, [], { input, encoding: "utf8", maxBuffer: 1024 * 1024 * 64 });
if (tool.status !== 0) throw new Error("spoken-punctuation-cli failed: " + tool.stderr);
const converted = tool.stdout.split("\n").filter(Boolean).map((line) => JSON.parse(line).text);

const groups = new Map();
runs.forEach((row, index) => {
  const ref = manifest.get(row.file);
  const key = row.engine + ":" + row.model + "\0" + row.lang;
  if (!groups.has(key)) groups.set(key, { off: [], on: [] });
  for (const [mode, text] of [["off", row.status === "OK" ? row.text : ""], ["on", converted[index]]]) {
    const marks = markAgreement(ref.reference, text);
    const refWords = normalizeWords(ref.reference);
    groups.get(key)[mode].push({
      file: row.file,
      ...marks,
      commands_left: commandWordsLeft(text, row.lang),
      spoken_commands: commandWordsLeft(ref.reference_spoken, row.lang),
      word_errors: editDistance(refWords, normalizeWords(text)),
      ref_words: refWords.length,
    });
  }
});

const sum = (list, field) => list.reduce((total, item) => total + item[field], 0);
const pct = (num, den) => (den === 0 ? "" : ((num / den) * 100).toFixed(1));
const lines = [
  "| engine | lang | recordings | spoken punctuation | mark recall % | mark precision % | command words in output (spoken reference has) | WER vs written form % |",
  "|---|---|---:|---|---:|---:|---:|---:|",
];
const report = [];
for (const [key, modes] of [...groups.entries()].toSorted()) {
  const [engine, lang] = key.split("\0");
  for (const mode of ["off", "on"]) {
    const list = modes[mode];
    const row = {
      engine,
      lang,
      mode,
      recordings: list.length,
      recall: sum(list, "shared") / sum(list, "reference_marks"),
      precision: sum(list, "output_marks") ? sum(list, "shared") / sum(list, "output_marks") : null,
      commands_left: sum(list, "commands_left"),
      spoken_commands: sum(list, "spoken_commands"),
      wer: sum(list, "word_errors") / sum(list, "ref_words"),
      clips: list,
    };
    report.push(row);
    lines.push(
      "| " + [engine, lang, list.length, mode, pct(sum(list, "shared"), sum(list, "reference_marks")),
        pct(sum(list, "shared"), sum(list, "output_marks")), row.commands_left + " of " + row.spoken_commands,
        pct(sum(list, "word_errors"), sum(list, "ref_words"))].join(" | ") + " |",
    );
  }
}
console.log(lines.join("\n"));
if (args.out) writeFileSync(args.out, JSON.stringify(report, null, 2) + "\n");
