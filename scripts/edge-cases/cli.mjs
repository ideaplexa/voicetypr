#!/usr/bin/env node
// The edge-case bank's commands. Usage: perf-corpus/edge-cases/README.md.
// Output is case ids and counts; transcript text, audio and paths are never
// printed.
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import {
  BankError,
  CLASSES,
  IMPORTED,
  REPO,
  addCase,
  countTable,
  goldenRows,
  importCases,
  loadBank,
  refuseInsideGit,
  toJsonl,
  trainingPairs,
  writeScoreboardCorpus,
} from "./bank.mjs";
import { correctionStats, startCorrectionServer } from "./correct.mjs";
import { buildMix, candidatePairs, mixReport } from "./pairs.mjs";

const [command, ...rest] = process.argv.slice(2);
const args = {};
for (let i = 0; i < rest.length; i++) {
  const key = rest[i].replace(/^--/, "");
  const next = rest[i + 1];
  if (next === undefined || next.startsWith("--")) args[key] = true;
  else args[key] = rest[++i];
}
const bankArg = typeof args.bank === "string" ? args.bank : process.env.VOICETYPR_EDGE_BANK || undefined;
const bank = bankArg ? resolve(bankArg) : undefined;

function fail(message) {
  console.error("edge-cases: " + message);
  process.exit(1);
}
process.on("uncaughtException", (error) => fail(error instanceof BankError ? error.message : "failed (" + (error.code || error.name) + ")"));

function loaded() {
  const result = loadBank({ bank });
  if (result.errors.length) fail("invalid cases:\n" + result.errors.join("\n"));
  return result.cases;
}

// Text comes from a file or stdin, never from the command line, so it never
// shows in a process list or shell history.
function readText(source, what) {
  if (source === undefined) fail("--" + what + " is required (a file, or - for stdin)");
  const text = readFileSync(source === "-" ? 0 : source, "utf8");
  return text.replace(/\r?\n$/, "");
}

switch (command) {
  case "import": {
    const text = toJsonl(importCases());
    if (args.check) {
      if (!existsSync(IMPORTED) || readFileSync(IMPORTED, "utf8").replace(/\r\n/g, "\n") !== text) fail("imported.jsonl is out of date; run pnpm bank:import");
      console.log("imported.jsonl is current");
    } else {
      writeFileSync(IMPORTED, text);
      console.log("wrote " + text.trim().split("\n").length + " cases");
    }
    break;
  }
  case "validate": {
    console.log(loaded().length + " cases valid");
    break;
  }
  case "counts": {
    console.log(countTable(loaded()));
    break;
  }
  case "add": {
    if (!bank) fail("--bank <folder> (or VOICETYPR_EDGE_BANK) is required");
    if (typeof args.recording !== "string" || !existsSync(args.recording)) fail("--recording must name a recording on this machine");
    if (args["consent-recording"] !== "yes") fail("--consent-recording yes is required: only consented recordings enter the bank");
    if (!["yes", "no"].includes(args["training-consent"])) fail("--training-consent yes|no is required");
    if (typeof args.engine !== "string" || !args.engine.includes(":")) fail("--engine engine:model is required, for example whisper:large-v3");
    if (!CLASSES.stt.includes(args.class)) fail("--class must be one of " + CLASSES.stt.join(", "));
    let observed;
    if (typeof args["transcribe-with"] === "string") {
      const [engine, model] = [args.engine.slice(0, args.engine.indexOf(":")), args.engine.slice(args.engine.indexOf(":") + 1)];
      const run = spawnSync(args["transcribe-with"], ["transcribe", "--file", args.recording, "--engine", engine, "--model", model, "--language", args.language, "--json"], {
        encoding: "utf8",
        maxBuffer: 1024 * 1024 * 64,
      });
      if (run.status !== 0) fail("the transcribe command failed with exit code " + run.status);
      let result;
      try {
        result = JSON.parse(run.stdout);
      } catch {
        fail("the transcribe command did not print JSON");
      }
      if (typeof result?.text !== "string" || result.error !== undefined) fail("the transcribe command returned no transcript");
      observed = result.text;
    } else if (args.observed !== undefined) {
      observed = readText(args.observed, "observed");
    }
    const id = addCase({
      bank,
      recording: args.recording,
      language: args.language,
      className: args.class,
      engine: args.engine,
      expected: readText(args.expected, "expected"),
      observed,
      trainingConsent: args["training-consent"] === "yes",
    });
    console.log("added " + id);
    break;
  }
  case "export": {
    if (typeof args.out !== "string") fail("--out is required");
    refuseInsideGit(args.out, "--out");
    const cases = loaded();
    if (args.to === "golden") {
      mkdirSync(dirname(args.out), { recursive: true });
      const rows = goldenRows(cases);
      writeFileSync(args.out, toJsonl(rows));
      console.log("wrote " + rows.length + " polish cases");
    } else if (args.to === "pairs") {
      mkdirSync(dirname(args.out), { recursive: true });
      const pairs = trainingPairs(cases);
      writeFileSync(args.out, pairs.length ? toJsonl(pairs) : "");
      console.log("wrote " + pairs.length + " training pairs");
    } else if (args.to === "manifest") {
      mkdirSync(args.out, { recursive: true });
      const fleurs = typeof args.fleurs === "string" ? args.fleurs : undefined;
      console.log("wrote " + writeScoreboardCorpus(cases, { out: args.out, fleurs, bank }) + " recordings");
    } else {
      fail("--to golden|manifest|pairs");
    }
    break;
  }
  case "pairs": {
    for (const flag of ["corpus", "runs", "pair", "guard", "out"]) if (typeof args[flag] !== "string") fail("--" + flag + " is required");
    refuseInsideGit(args.out, "--out");
    const corpora = args.corpus.split(",");
    const runFiles = args.runs.split(",");
    if (corpora.length !== runFiles.length) fail("give one --runs file per --corpus folder");
    const jsonl = (path) => readFileSync(path, "utf8").split(/\r?\n/).filter(Boolean).map((line) => JSON.parse(line));
    const [engine, model] = [args.pair.slice(0, args.pair.indexOf(":")), args.pair.slice(args.pair.indexOf(":") + 1)];
    const clips = [];
    let missing = 0;
    // Only a training or dev split with a stated licence; never an evaluation
    // set, and never a sentence of the pinned FLEURS test sample.
    const TRAINING_LICENCES = ["CC-BY-4.0", "CC0-1.0"];
    const sentenceKey = (text) => text.normalize("NFC").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
    const evalSentences = new Set(jsonl(join(REPO, "perf-corpus/real-speech/fleurs-replay.jsonl")).map((row) => sentenceKey(row.reference)));
    const fleursTest = new Set(Object.values(JSON.parse(readFileSync(join(REPO, "scripts/real-speech/fleurs-clips.json"), "utf8")).clips).flatMap((rows) => rows.map((row) => row.sentence_id)));
    corpora.forEach((corpus, i) => {
      const meta = JSON.parse(readFileSync(join(corpus, "corpus-meta.json"), "utf8"));
      if (!["train", "dev"].includes(meta.split) || !TRAINING_LICENCES.includes(meta.licence) || typeof meta.source !== "string")
        fail("corpus " + (i + 1) + " is not a train or dev split under " + TRAINING_LICENCES.join(" or ") + " in corpus-meta.json");
      const fleurs = /fleurs/i.test(meta.source);
      const runs = new Map(jsonl(runFiles[i]).filter((row) => row.engine === engine && row.model === model && row.status === "OK").map((row) => [row.file, row.text]));
      for (const clip of jsonl(join(corpus, "manifest.jsonl"))) {
        if (typeof clip.sentence_id !== "string" || typeof clip.reference !== "string") fail("corpus " + (i + 1) + " has a clip without sentence_id or reference");
        if ((fleurs && fleursTest.has(clip.sentence_id)) || evalSentences.has(sentenceKey(clip.reference))) fail("corpus " + (i + 1) + " holds a sentence of an evaluation set");
        if (!runs.has(clip.file)) missing++;
        else clips.push({ ...clip, file: meta.source + "/" + clip.file, audio_path: resolve(corpus, clip.file), source: meta.source, text: runs.get(clip.file) });
      }
    });
    const { pairs, queue } = candidatePairs(clips);
    const guard = spawnSync(args.guard, { input: pairs.map((p) => JSON.stringify({ input: p.input, output: p.target })).join("\n") + "\n", encoding: "utf8", maxBuffer: 1 << 28 });
    if (guard.status !== 0) fail("the guard tool failed with exit code " + guard.status);
    const verdicts = guard.stdout.split("\n").filter(Boolean).map((line) => JSON.parse(line));
    if (verdicts.length !== pairs.length) fail("the guard tool answered " + verdicts.length + " of " + pairs.length + " pairs");
    const rejected = {};
    const kept = pairs.filter((pair, i) => {
      if (verdicts[i].ok) return true;
      const key = pair.slice + "|" + verdicts[i].reason;
      rejected[key] = (rejected[key] || 0) + 1;
      return false;
    });
    const total = typeof args.total === "string" ? Number(args.total) : Infinity;
    const mix = buildMix(kept, { total });
    mkdirSync(args.out, { recursive: true });
    for (const name of ["pairs.jsonl", "pool.jsonl", "human-queue.jsonl", "report.json"]) refuseInsideGit(join(args.out, name), "--out");
    writeFileSync(join(args.out, "pairs.jsonl"), toJsonl(mix.pairs));
    writeFileSync(join(args.out, "pool.jsonl"), toJsonl(kept));
    writeFileSync(join(args.out, "human-queue.jsonl"), queue.length ? toJsonl(queue) : "");
    const queued = queue.reduce((acc, q) => ({ ...acc, [q.class + "|" + q.language]: (acc[q.class + "|" + q.language] || 0) + 1 }), {});
    const report = { clips: clips.length, missing_runs: missing, queued, guard_rejected: rejected, pool: mixReport(kept), mix: mixReport(mix.pairs), unfilled: mix.unfilled, planned_total: mix.plannedTotal };
    writeFileSync(join(args.out, "report.json"), JSON.stringify(report, null, 1) + "\n");
    console.log(clips.length + " clips, " + queue.length + " queued for a person, " + kept.length + " pairs passed the guard, " + mix.pairs.length + " in the plan mix (" + Math.round(report.mix.multilingual * 100) + "% multilingual; unfilled: " + (mix.unfilled.join(", ") || "none") + ")");
    break;
  }
  case "correct": {
    if (typeof args.queue !== "string" || typeof args.out !== "string") fail("--queue <human-queue.jsonl> and --out <corrections.jsonl> are required");
    refuseInsideGit(args.out, "--out");
    if (args.report) {
      const rows = existsSync(args.out) ? readFileSync(args.out, "utf8").split(/\r?\n/).filter(Boolean).map((line) => JSON.parse(line)) : [];
      const mine = rows.filter((row) => (typeof args.who !== "string" || row.who === args.who) && (typeof args.task !== "string" || row.task === args.task));
      console.log(JSON.stringify(correctionStats(mine)));
      break;
    }
    const task = typeof args.task === "string" ? args.task : "target";
    if (typeof args.who !== "string") fail("--who <your name> is required, so each person's time is kept apart");
    const who = args.who;
    const server = await startCorrectionServer({ queue: args.queue, out: args.out, task, who, port: Number(args.port) || 0 });
    console.log(server.size + " clips queued. Open " + server.url + " in your browser; Ctrl-C stops.");
    break;
  }
  case "test": {
    loaded();
    const env = { ...process.env };
    if (bank) env.VOICETYPR_EDGE_BANK = bank;
    else delete env.VOICETYPR_EDGE_BANK;
    // Windows test binaries need the Common-Controls manifest run-tests.ps1 adds.
    const [program, testArgs] =
      process.platform === "win32"
        ? ["powershell", ["-ExecutionPolicy", "Bypass", "-File", "run-tests.ps1", "-TestFilter", "edge_case_bank"]]
        : ["cargo", ["test", "--lib", "--", "edge_case_bank"]];
    const run = spawnSync(program, testArgs, { cwd: join(REPO, "src-tauri"), env, stdio: "inherit" });
    process.exit(run.status ?? 1);
  }
  default:
    fail("commands: import [--check] | validate | counts | add | export --to golden|manifest|pairs | test  (each takes --bank <folder>) | pairs | correct");
}
