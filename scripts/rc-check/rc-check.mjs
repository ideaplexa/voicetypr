#!/usr/bin/env node
// RC check runner: real dictation takes through the app's own pipeline, from
// public clips, with no window, focus change, paste, clipboard or audio device.
// Each take is one `voicetypr dictate take --json` against a running app (the
// installed one, or your own build with --launch). Prints one JSON line per
// take (timings, word counts, WER, failed bounds) and a summary; never the
// transcript. Exit 1 when any take fails.
//
//   node scripts/rc-check/fetch-clips.mjs --out <clips>
//   node scripts/rc-check/rc-check.mjs --bin <voicetypr> --clips <clips> [options]
//
// Options:
//   --rows a,b         single, back-to-back, cancel, long, idle, soak (default: single,back-to-back,cancel,long)
//   --engines X        selected (default: the app's own choice), installed (every
//                      downloaded local model), or engine:model,engine:model
//   --bounds <file>    bound rules (default: bounds.json beside this script)
//   --idle-minutes N   idle row: minutes between its two takes (default 10)
//   --soak-minutes N   soak row: length (default 60); a take every 1-15 min
//   --seed N           soak schedule seed (default: time)
//   --out <file>       also append the JSON lines to this file
//   --launch           start --bin as the app first and stop it (by its pid) at the end;
//                      only for your own build under its own identifier
//   --inject-stall-ms N  debug builds only: stall every take's engine stage (proves the bounds catch it)
import { spawn, spawnSync } from "node:child_process";
import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { DEFAULT_ROWS, ROWS, installedLocalEngines, parseArgs, parseEngines, platformKey, record, soakGaps, summary } from "./lib.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function fail(message) {
  console.error(`rc-check: ${message}`);
  process.exit(2);
}

let args;
try {
  args = parseArgs(process.argv.slice(2), {
    values: new Set(["bin", "clips", "rows", "engines", "bounds", "idle-minutes", "soak-minutes", "seed", "out", "inject-stall-ms"]),
    flags: new Set(["launch"]),
  });
} catch (error) {
  fail(error.message);
}
if (!args.bin || !args.clips) fail("--bin and --clips are required (see the header of this file)");
const bin = resolve(args.bin);
const clipsDir = resolve(args.clips);
const pins = JSON.parse(readFileSync(join(here, "clips.json"), "utf8"));
const referencesPath = join(clipsDir, "references.json");
if (!existsSync(referencesPath)) fail("no references.json in --clips; run fetch-clips.mjs first");
const references = JSON.parse(readFileSync(referencesPath, "utf8"));
const rules = JSON.parse(readFileSync(resolve(args.bounds ?? join(here, "bounds.json")), "utf8")).rules;
const rows = (args.rows ?? DEFAULT_ROWS.join(",")).split(",").map((r) => r.trim()).filter(Boolean);
for (const row of rows) if (!ROWS.includes(row)) fail(`unknown row ${row}`);
const platform = platformKey();
const records = [];
const warmed = new Set();
const RETRY_BEFORE_START = new Set(["license_loading", "not_ready", "still_finishing"]);

function emit(line) {
  const text = JSON.stringify(line);
  console.log(text);
  if (args.out) appendFileSync(args.out, text + "\n");
}

function cli(argv, timeoutMs) {
  const run = spawnSync(bin, argv, { encoding: "utf8", timeout: timeoutMs, maxBuffer: 16 << 20 });
  const last = (run.stdout ?? "").trim().split("\n").filter(Boolean).pop();
  try {
    return { status: run.status, value: last ? JSON.parse(last) : null };
  } catch {
    return { status: run.status, value: null };
  }
}

function clipFiles(ids) {
  return ids.map((id) => {
    const file = join(clipsDir, `${id}.flac`);
    if (!existsSync(file)) fail(`missing clip ${id}; run fetch-clips.mjs`);
    return file;
  });
}

function seconds(ids) {
  return ids.reduce((sum, id) => sum + (pins.clips.find((c) => c.id === id)?.seconds ?? 0), 0);
}

function take(row, index, ids, engine, { cancelAfterMs } = {}) {
  const argv = ["dictate", "take", "--json", ...clipFiles(ids).flatMap((f) => ["--file", f])];
  if (engine) argv.push("--engine", engine.engine, "--model", engine.model);
  if (cancelAfterMs != null) argv.push("--cancel-after-ms", String(cancelAfterMs));
  if (args["inject-stall-ms"]) argv.push("--inject-stall-ms", args["inject-stall-ms"]);
  const timeoutMs = Math.ceil((2 * seconds(ids) + 240) * 1000);
  let value = null;
  // A take refused before it started (licence still loading after launch, the
  // previous take still finishing) is asked again, for up to a minute.
  for (let attempt = 0; attempt < 60; attempt += 1) {
    ({ value } = cli(argv, timeoutMs));
    if (!RETRY_BEFORE_START.has(value?.ended ?? value?.outcome)) break;
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1000);
  }
  const result = value ?? { ended: "failed" };
  const key = `${result.engine ?? engine?.engine ?? ""}:${result.model ?? engine?.model ?? ""}`;
  const cold = !warmed.has(key);
  if (result.ended === "text") warmed.add(key);
  const line = record({
    cold,
    row,
    index,
    result,
    reference: ids.map((id) => references[id] ?? "").join(" "),
    expect: cancelAfterMs != null ? "cancelled" : "text",
    rules,
    platform,
    requested: engine,
  });
  if (result.ok === false && result.message) line.message = result.message;
  records.push(line);
  emit(line);
  return line;
}

async function launch() {
  const child = spawn(bin, [], { stdio: "ignore", env: process.env });
  const exited = new Promise((r) => child.once("exit", r));
  for (let i = 0; i < 180; i += 1) {
    const { value } = cli(["dictate", "stop", "--json"], 10_000);
    if (value && !["not_running", "not_ready", "no_answer"].includes(value.outcome)) return { child, exited };
    if (child.exitCode != null) break;
    await sleep(1000);
  }
  child.kill();
  fail("the launched app never answered");
}

function engines() {
  const value = args.engines ?? "selected";
  if (value === "selected") return [null];
  if (value === "installed") {
    const { value: models } = (() => {
      const run = spawnSync(bin, ["models", "--json"], { encoding: "utf8", timeout: 120_000 });
      try { return { value: JSON.parse(run.stdout) }; } catch { return { value: null }; }
    })();
    const found = models ? installedLocalEngines(models) : [];
    if (!found.length) fail("no downloaded local model found by `models --json`");
    return found;
  }
  return parseEngines(value);
}

const launched = args.launch ? await launch() : null;
try {
  const list = engines();
  const first = list[0];
  for (const row of rows) {
    const ids = pins.rows[row];
    if (row === "single") list.forEach((engine, i) => take(row, i, ids, engine));
    if (row === "back-to-back") ids.forEach((id, i) => take(row, i, [id], first));
    if (row === "cancel") take(row, 0, ids, first, { cancelAfterMs: 3000 });
    if (row === "long") take(row, 0, ids, first);
    if (row === "idle") {
      take(row, 0, ids, first);
      await sleep(Number(args["idle-minutes"] ?? 10) * 60_000);
      take(row, 1, ids, first);
    }
    if (row === "soak") {
      const seed = Number(args.seed ?? Date.now() % 2 ** 31);
      const gaps = soakGaps(Number(args["soak-minutes"] ?? 60), seed);
      emit({ row, seed, takes: gaps.length + 1, gaps_ms: gaps });
      take(row, 0, [ids[0]], first);
      for (const [i, gap] of gaps.entries()) {
        await sleep(gap);
        take(row, i + 1, [ids[(i + 1) % ids.length]], first);
      }
    }
  }
} finally {
  if (launched) {
    launched.child.kill();
    await Promise.race([launched.exited, sleep(10_000)]);
  }
}
const result = summary(records);
emit({ summary: result });
process.exit(result.ok ? 0 : 1);
