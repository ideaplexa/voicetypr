#!/usr/bin/env node
// Formats the hidden stop-probe's JSON lines (scripts/stop-stage-rows.ps1) as
// one Markdown table: a column per row, engine and model state, a line per
// stage, each cell the median in milliseconds. The lines hold numbers and
// closed codes only, and so does the table.
//
// Usage: node scripts/stop-stage-table.cjs <row>=<lines.jsonl> ...
const fs = require("node:fs");

const STAGES = [
  ["hotkey_to_handler_ms", "Hotkey to handler"],
  ["post_roll_ms", "Post-roll"],
  ["drain_ms", "Drain"],
  ["writer_tap_join_ms", "Writer and tap join"],
  ["recorder_stop_ms", "Recorder stop (handler to stopped)"],
  ["normalize_read_ms", "Normalize: read and resample"],
  ["normalize_gain_ms", "Normalize: gain"],
  ["normalize_trim_ms", "Normalize: trim"],
  ["normalize_write_ms", "Normalize: write"],
  ["normalize_ms", "Normalize total"],
  ["queue_ms", "Queue"],
  ["engine_admission_ms", "Engine admission"],
  ["model_load_ms", "Model load"],
  ["decode_ms", "Decode"],
  ["decode_ratio", "Decode / CLI decode"],
  ["engine_ms", "Engine total"],
  ["writing_ms", "Writing"],
  ["land_ms", "Land"],
  ["pill_settle_ms", "Pill settle (fixed 20 ms sleep; no pill)"],
  ["leading_space_ms", "Leading-space probe"],
  ["clipboard_settle_ms", "Clipboard settle"],
  ["pre_paste_ms", "Pre-paste"],
  ["sendinput_settle_ms", "SendInput settle"],
  ["release_to_text_ms", "Release to text"],
  ["release_to_sendinput_ms", "Release to SendInput (incl. pill settle)"],
];

function median(values) {
  const sorted = values.filter((v) => typeof v === "number" && Number.isFinite(v)).sort((a, b) => a - b);
  if (sorted.length === 0) return null;
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function parseLines(text) {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

// A row's takes, grouped by engine and model state in take order: "cold" is
// the engine's first load in the process, "reload" a later load (after
// another engine unloaded it), "warm" no load.
function series(row, lines) {
  const takes = lines.filter((l) => l.kind === "take").sort((a, b) => a.take - b.take);
  const cli = new Map(lines.filter((l) => l.kind === "cli").map((l) => [l.engine, l.decode_ms]));
  const loaded = new Set();
  const groups = new Map();
  for (const take of takes) {
    let state = "warm";
    if (take.model_cold === 1) {
      state = loaded.has(take.engine) ? "reload" : "cold";
      loaded.add(take.engine);
    }
    const key = `${take.engine} ${state}`;
    if (!groups.has(key)) groups.set(key, { row, engine: take.engine, state, clip: take.clip, takes: [] });
    groups.get(key).takes.push(take);
  }
  return [...groups.values()].map((group) => {
    const cliDecode = cli.get(group.engine);
    const ratios = group.takes.map((t) =>
      typeof t.decode_ms === "number" && typeof cliDecode === "number" && cliDecode > 0 ? t.decode_ms / cliDecode : null,
    );
    const values = Object.fromEntries(
      STAGES.map(([field]) => [field, field === "decode_ratio" ? median(ratios) : median(group.takes.map((t) => t[field]))]),
    );
    return { ...group, n: group.takes.length, values };
  });
}

function cell(field, value) {
  if (value === null) return "–";
  return field === "decode_ratio" ? value.toFixed(2) : value.toFixed(1);
}

function formatTable(rows) {
  const columns = rows.flatMap(({ name, lines }) => series(name, lines));
  if (columns.length === 0) return "No stop-probe takes were recorded.\n";
  const header = ["Stage (median ms)", ...columns.map((c) => `${c.row}: ${c.engine} ${c.state} (n=${c.n})`)];
  const out = [`| ${header.join(" | ")} |`, `|${header.map(() => " --- ").join("|")}|`];
  for (const [field, label] of STAGES) {
    out.push(`| ${label} | ${columns.map((c) => cell(field, c.values[field])).join(" | ")} |`);
  }
  return `${out.join("\n")}\n`;
}

if (require.main === module) {
  const rows = process.argv.slice(2).map((arg) => {
    const at = arg.indexOf("=");
    if (at < 1) throw new Error("Each argument is <row>=<lines.jsonl>");
    return { name: arg.slice(0, at), lines: parseLines(fs.readFileSync(arg.slice(at + 1), "utf8")) };
  });
  process.stdout.write(formatTable(rows));
}

module.exports = { formatTable, parseLines, series, median };
