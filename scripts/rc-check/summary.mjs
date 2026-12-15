#!/usr/bin/env node
// Markdown table of an rc-check results file: timings and counts, no text.
import { readFileSync } from "node:fs";

const lines = readFileSync(process.argv[2], "utf8").trim().split("\n").map((l) => JSON.parse(l));
const takes = lines.filter((l) => l.row && l.take != null && l.ended);
const checks = lines.filter((l) => l.check);
const cell = (v) => (v == null ? "" : String(v));
const verdict = (l) => (l.ok ? "PASS" : `FAIL ${l.fails.map((f) => f.rule).join(", ")}`);
console.log("### RC check (headless)\n");
console.log("| row | take | faults | engine | ended | audio ms | file ms | stop ms | prepare ms | inference ms | formatting ms | stop to text ms | WER | result |");
console.log("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
for (const t of takes) {
  const s = t.stages ?? {};
  console.log(`| ${t.row} | ${t.take} | ${cell(t.faults?.join(" "))} | ${cell(t.engine)} ${cell(t.model)} | ${t.ended} | ${cell(s.audio_ms)} | ${cell(s.file_audio_ms)} | ${cell(s.stop_ms)} | ${cell(s.prepare_ms)} | ${cell(s.inference_ms)} | ${cell(s.formatting_ms)} | ${cell(s.stop_to_text_ms)} | ${cell(t.wer)} | ${verdict(t)} |`);
}
for (const c of checks) console.log(`\n- ${c.row} after take ${c.take}: ${c.check} ${verdict(c)}`);
