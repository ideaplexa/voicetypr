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
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { DEFAULT_ROWS, ROWS, feedSamples, faultChecks, fragmentChecks, hangChecks, lossChecks, installedLocalEngines, parseArgs, parseEngines, platformKey, record, soakGaps, summary } from "./lib.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function fail(message) {
  console.error(`rc-check: ${message}`);
  process.exit(2);
}

let args;
try {
  args = parseArgs(process.argv.slice(2), {
    values: new Set(["bin", "clips", "rows", "engines", "bounds", "idle-minutes", "soak-minutes", "seed", "out", "inject-stall-ms", "retry-wait-minutes"]),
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

function take(row, index, ids, engine, { cancelAfterMs, faults = [], persist = false, expect, checks, scripted = false } = {}) {
  const argv = ["dictate", "take", "--json", ...clipFiles(ids).flatMap((f) => ["--file", f])];
  if (engine) argv.push("--engine", engine.engine, "--model", engine.model);
  if (cancelAfterMs != null) argv.push("--cancel-after-ms", String(cancelAfterMs));
  for (const fault of faults) argv.push("--fault", fault);
  if (persist) argv.push("--persist");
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
  // A faulted take keeps part of the audio, and the test sidecar's text is not
  // speech: neither gets a WER or latency bounds.
  const faulted = faults.length > 0 || scripted;
  const line = record({
    cold,
    row,
    index,
    result,
    reference: faulted ? "" : ids.map((id) => references[id] ?? "").join(" "),
    expect: expect ?? (cancelAfterMs != null ? "cancelled" : "text"),
    rules: faulted ? [] : rules,
    platform,
    requested: engine,
    extra: checks ? checks(result) : [],
  });
  if (faults.length > 0) line.faults = faults;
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

function kept() {
  const { value } = cli(["dictate", "kept", "--json"], 30_000);
  return Array.isArray(value) ? value : null;
}

function check(row, index, name, fails) {
  const line = { row, take: index, check: name, ok: fails.length === 0, fails };
  records.push(line);
  emit(line);
}

async function faultDisk(row, engine) {
  const short = ["6930-75918-0002"];
  const mid = ["6930-75918-0003"];
  const long = [2, 4, 5, 4, 3, 4, 5, 4, 2, 4].map((n) => `6930-75918-000${n}`);
  const lengths = new Map(pins.clips.map(({ id }) => [id, feedSamples(readFileSync(clipFiles([id])[0]))]));
  const coverage = (ids) => {
    const fedSamples = ids.reduce((n, id) => n + lengths.get(id), 0);
    return { fedSamples, fedMs: fedSamples / 48 };
  };
  const losses = (ids) => (r) => [...faultChecks(r), ...lossChecks(r, coverage(ids))];
  let i = 0;
  const next = () => take(row, i++, short, engine, { checks: losses(short) });
  const fragments = [];
  const fragment = (fault, loss) => {
    const before = kept();
    let generation;
    take(row, i++, long, engine, {
      faults: [fault],
      persist: true,
      expect: "no_text",
      checks: (r) => {
        generation = r.take ?? null;
        return [
          ...faultChecks(r, { fileMs: 15_000 }),
          ...lossChecks(r, { ...coverage(long), fragment: 720_000, loss }),
        ];
      },
    });
    const existing = new Set(before?.map((k) => k.id));
    const added = before ? (kept() ?? []).filter((k) => !existing.has(k.id)) : [];
    check(row, i - 1, "kept-incomplete", fragmentChecks(added, { fileMs: 15_000, generation }));
    fragments.push({ id: added[0]?.id, generation });
  };
  take(row, i++, short, engine, { faults: ["capture-open"], expect: "no_text", checks: losses(short) });
  next();
  fragment("capture-write=15000", "kept.incomplete.disk_full");
  next();
  fragment("capture-io=15000", "kept.incomplete.write_failed");
  next();
  take(row, i++, mid, engine, { faults: ["capture-finalize"], expect: ["text", "no_text"], checks: losses(mid) });
  next();
  take(row, i++, short, engine, {
    faults: ["history-write"],
    persist: true,
    checks: (r) => [
      ...losses(short)(r),
      ...["history_write_errors", "log_write_errors"].filter((key) => !r.stages?.[key]).map((rule) => ({ rule })),
    ],
  });
  next();
  await sleep(Number(args["retry-wait-minutes"] ?? 10.5) * 60_000);
  const later = kept() ?? [];
  for (const { id, generation } of fragments) {
    const entries = later.filter((k) => id && k.id === id);
    check(row, i, "kept-incomplete-later", fragmentChecks(entries, { fileMs: 15_000, generation }));
  }
  next();
}

/**
 * The Parakeet sidecar stalling (MOI-1686), on the test sidecar
 * (fake-parakeet.py, macOS): its first inference after a load, or after 20 s
 * without one, waits 16 s. A take after 35 s idle and a 62 s take must not
 * pay that wait after the stop; a sidecar that dies mid-final, a 16 s final,
 * and a 16 s final cancelled while it waits (its answer then comes late) must
 * each end in one outcome, and every next take must get its own text.
 */
async function faultHang(row, engine) {
  const planPath = process.env.VOICETYPR_FAKE_PARAKEET_PLAN;
  if (!planPath) fail("fault-hang runs on the test sidecar only (scripts/rc-check/ci.sh faults, macOS)");
  const eventsPath = `${planPath}.events`;
  if (!existsSync(eventsPath)) writeFileSync(eventsPath, "");
  const events = () => readFileSync(eventsPath, "utf8").trim().split("\n");
  const base = { reload_ms: 16_000, drop_after_ms: 20_000 };
  const plan = (extra = {}) => writeFileSync(planPath, JSON.stringify({ ...base, ...extra }));
  const own = (r) => hangChecks(r);
  const quick = (r) => hangChecks(r, { stopToTextMs: 4_000 });
  let i = 0;
  const witnessed = (...markers) => check(row, i - 1, markers[0],
    markers.some((m) => events().includes(m)) ? [] : [{ rule: "fault-not-observed" }]);
  plan();
  take(row, i++, ["6930-75918-0002"], engine, { scripted: true, checks: own });
  witnessed("cold-predict", "cold-warm");
  writeFileSync(eventsPath, "");
  await sleep(35_000);
  take(row, i++, ["6930-75918-0003"], engine, { scripted: true, checks: quick });
  witnessed("cold-warm");
  plan({ block_mid: true });
  take(row, i++, ["6930-75918-0001", "6930-75918-0003", "6930-75918-0004", "6930-75918-0005"], engine, { scripted: true, checks: quick });
  witnessed("mid-warm");
  plan({ kill_transcribe: true });
  take(row, i++, ["6930-75918-0004"], engine, { scripted: true, expect: "no_text", checks: own });
  witnessed("worker-exit");
  plan();
  take(row, i++, ["6930-75918-0009"], engine, { scripted: true, checks: own });
  plan({ block_transcribe_ms: 16_000 });
  take(row, i++, ["6930-75918-0005"], engine, { scripted: true, checks: own });
  witnessed("final-block");
  plan();
  take(row, i++, ["6930-75918-0009"], engine, { scripted: true, checks: own });
  plan({ late: true });
  take(row, i++, ["6930-75918-0002"], engine, {
    scripted: true,
    cancelAfterMs: 9_030,
    checks: own,
  });
  witnessed("late-started");
  plan();
  take(row, i++, ["6930-75918-0001"], engine, { scripted: true, checks: own });
  witnessed("late-sent", "late-disconnected");
}

// Initialize the fake Parakeet sidecar plan/events BEFORE launch() so a
// startup keep-warm ("cold-warm") that begins during launch is preserved.
if (rows.includes("fault-hang") && process.env.VOICETYPR_FAKE_PARAKEET_PLAN) {
  const planPath = process.env.VOICETYPR_FAKE_PARAKEET_PLAN;
  writeFileSync(planPath, JSON.stringify({ reload_ms: 16_000, drop_after_ms: 20_000 }));
  writeFileSync(`${planPath}.events`, "");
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
    if (row === "fault-disk") await faultDisk(row, first);
    if (row === "fault-hang") await faultHang(row, first);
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
