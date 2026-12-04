// The harness's --cleanup stage: every transcript goes through the app's own
// Polish path (`voicetypr polish-eval`, live mode with --record), and each
// polished text is checked for heuristic signs of changed meaning against its
// transcript (meaning.mjs). Needs a cleanup key (see README) and costs one
// Polish call per transcript Polish does not skip. Recordings and reports hold
// transcript text, so --out must be outside every Git worktree.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { wilson } from "../perf-harness/score.mjs";
import { meaningChanges } from "./meaning.mjs";

const caseId = (row) => `${row.engine}:${row.model}:${row.file}:r${row.rep}`;
const label = (spec) => spec.replace(/[^A-Za-z0-9_.-]+/g, "_");
const providerOf = (spec) => spec.split(":")[0];

// OPENAI_API_KEY becomes VOICETYPR_AI_API_KEY_OPENAI, which only debug CLI
// builds read (cli.rs, warm_ai_key_cache). Keys go to the child process
// environment only, never into a file or the report.
function keyEnv(providers) {
  const env = { ...process.env };
  for (const provider of providers) {
    const key = process.env[`${provider.toUpperCase()}_API_KEY`];
    if (key) env[`VOICETYPR_AI_API_KEY_${provider.toUpperCase()}`] = key;
  }
  return env;
}

function refuse(message) {
  throw new Error(`--cleanup: ${message}`);
}

export function checkCleanupAllowed({ corpusDir, outDir, spawn = spawnSync }) {
  const metaPath = join(corpusDir, "corpus-meta.json");
  const meta = existsSync(metaPath) ? JSON.parse(readFileSync(metaPath, "utf8")) : {};
  if (/evaluation-only/i.test(meta.licence || "")) {
    refuse("this corpus's licence forbids sending it to providers that may train on it");
  }
  const git = spawn("git", ["-C", outDir, "rev-parse", "--is-inside-work-tree"], { encoding: "utf8" });
  if (git.status === 0 && git.stdout.trim() === "true") refuse("--out must be outside every Git worktree");
}

export function runCleanup({ bin, corpusDir, outDir, rows, pairs, judge, spawn = spawnSync }) {
  checkCleanupAllowed({ corpusDir, outDir, spawn });
  const dir = join(outDir, "cleanup");
  mkdirSync(dir, { recursive: true });
  const transcripts = rows.filter((row) => row.status === "OK" && row.text.trim());
  const golden = transcripts
    .map((row) => JSON.stringify({ id: caseId(row), input: row.text, style: "clean", language: row.lang, tags: [row.lang], expect: {} }))
    .join("\n") + "\n";
  const goldenPath = join(dir, "golden.jsonl");
  writeFileSync(goldenPath, golden);
  const byId = new Map(transcripts.map((row) => [caseId(row), row]));
  const results = [];
  for (const spec of pairs) {
    const [provider, model = ""] = spec.split(":");
    // Keyed to the transcripts, the cleanup model and the judge, so a rerun
    // reuses a recording only for exactly the same inputs and configuration.
    const key = createHash("sha256").update(`${spec}\0${judge ?? ""}\0${golden}`).digest("hex").slice(0, 12);
    const record = join(dir, `${label(spec)}-${key}.jsonl`);
    let error = null;
    if (!existsSync(record)) {
      // polish-eval creates its recording before the first result, so it
      // writes to a temporary name that is published only when every case
      // came back: an interrupted run is redone, never scored half-done.
      const partial = `${record}.partial`;
      rmSync(partial, { force: true });
      const run = spawn(
        bin,
        [
          "polish-eval",
          "--golden", goldenPath,
          "--provider", provider,
          ...(model ? ["--model", model] : []),
          "--record", partial,
          "--out", join(dir, `${label(spec)}-${key}-scorecard`),
          ...(judge ? ["--judge", judge] : []),
        ],
        { encoding: "utf8", maxBuffer: 1024 * 1024 * 64, env: keyEnv([provider, ...(judge ? [providerOf(judge)] : [])]) },
      );
      // polish-eval's errors carry no transcript or key text by design.
      if (run.error) error = "could not start the CLI";
      else if (run.status !== 0) error = `${run.stderr || ""}`.split(/\r?\n/).find((line) => line.trim())?.trim() || `polish-eval exited ${run.status}`;
      else if (readRecording(partial, byId).size !== byId.size) error = "polish-eval returned an incomplete recording";
      else renameSync(partial, record);
      rmSync(partial, { force: true });
    }
    const cleaned = existsSync(record) ? [...readRecording(record, byId).values()] : [];
    results.push({ spec, judge: judge ?? null, error, ...scoreCleanup(cleaned, byId) });
  }
  return results;
}

// Unique recorded cases that belong to these transcripts; a torn or foreign
// line makes the recording incomplete rather than aborting the report.
function readRecording(path, byId) {
  const found = new Map();
  if (!existsSync(path)) return found;
  for (const line of readFileSync(path, "utf8").split(/\r?\n/)) {
    if (!line.trim()) continue;
    try {
      const item = JSON.parse(line);
      if (byId.has(item.id) && !found.has(item.id)) found.set(item.id, item);
    } catch {
      // torn line
    }
  }
  return found;
}

// Only polished outputs are scored. A skip (Polish judged the text clean) and
// a fallback (the plain transcript is pasted) make no change by design and are
// counted on their own. Groups are per cleanup input engine and language, so
// each clip appears once per group.
export function scoreCleanup(cleaned, byId) {
  const groups = new Map();
  const flagged = [];
  for (const row of byId.values()) {
    const key = `${row.engine}:${row.model}\0${row.lang}`;
    if (!groups.has(key)) {
      groups.set(key, { engine: `${row.engine}:${row.model}`, lang: row.lang, expected: 0, polished: 0, skipped: 0, fallback: 0, flagged: 0, reasons: {} });
    }
    groups.get(key).expected += 1;
  }
  for (const item of cleaned) {
    const row = byId.get(item.id);
    const group = groups.get(`${row.engine}:${row.model}\0${row.lang}`);
    if (item.outcome === "skipped") {
      group.skipped += 1;
      continue;
    }
    if (item.outcome !== "polished") {
      group.fallback += 1;
      continue;
    }
    group.polished += 1;
    const reasons = meaningChanges(row.text, item.output, row.lang);
    if (reasons.length === 0) continue;
    group.flagged += 1;
    for (const reason of reasons) group.reasons[reason] = (group.reasons[reason] ?? 0) + 1;
    flagged.push({ id: item.id, lang: row.lang, reasons, input: row.text, output: item.output });
  }
  const languages = [...groups.values()]
    .map((group) => ({ ...group, flag_rate: wilson(group.flagged, group.polished) }))
    .toSorted((a, b) => `${a.engine}\0${a.lang}`.localeCompare(`${b.engine}\0${b.lang}`));
  return { cleaned: cleaned.length, expected: byId.size, languages, flagged: flagged.toSorted((a, b) => a.id.localeCompare(b.id)) };
}

export function renderCleanup(results) {
  const pct = (value) => (value === null ? "" : (value * 100).toFixed(1));
  const lines = ["## Cleanup: heuristic changed-meaning flags", ""];
  lines.push(
    "Share of polished transcripts flagged for a changed number, negation or language, or lost content (95% Wilson interval). Skips and fallbacks paste the transcript unchanged and are counted apart. A flag is a lead for a hand check, and some changes (a swapped role, an antonym) are never flagged, so this is not a measured changed-meaning rate until the flagged and a sample of unflagged outputs are read.",
    "",
  );
  for (const result of results) {
    const failed = result.error ? ` (not run: ${result.error.replaceAll("|", "\\|")})` : "";
    lines.push(`### ${result.spec}${result.judge ? `, judge ${result.judge}` : ""}: ${result.cleaned} of ${result.expected} transcripts recorded${failed}`, "");
    lines.push("| engine | lang | transcripts | polished | skipped | fallbacks | flagged % | number | negation | language | content lost |");
    lines.push("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for (const row of result.languages) {
      const rate = row.flag_rate;
      const language = Object.entries(row.reasons).filter(([key]) => key.startsWith("language:")).reduce((sum, [, n]) => sum + n, 0);
      lines.push(
        `| ${row.engine} | ${row.lang} | ${row.expected} | ${row.polished} | ${row.skipped} | ${row.fallback} | ${rate.value === null ? "" : `${pct(rate.value)} (${pct(rate.low)}–${pct(rate.high)})`} | ${row.reasons.number ?? 0} | ${row.reasons.negation ?? 0} | ${language} | ${row.reasons.content_lost ?? 0} |`,
      );
    }
    lines.push("");
  }
  return `${lines.join("\n")}\n`;
}
