// Pure helpers for the RC check runner (rc-check.mjs). Nothing here prints or
// stores transcript text.
import { homedir } from "node:os";
import { join } from "node:path";
import { wer, words } from "../e2e/helpers.mjs";

/** Tauri's app data folder for an identifier. */
export function appDataDir(identifier, platform = process.platform, env = process.env, home = homedir()) {
  if (platform === "darwin") return join(home, "Library", "Application Support", identifier);
  if (platform === "win32") return join(env.APPDATA ?? join(home, "AppData", "Roaming"), identifier);
  return join(env.XDG_DATA_HOME ?? join(home, ".local", "share"), identifier);
}

export const ROWS = ["single", "back-to-back", "cancel", "long", "idle", "soak"];
export const DEFAULT_ROWS = ["single", "back-to-back", "cancel", "long"];
export const LOCAL_ENGINES = new Set(["whisper", "parakeet"]);

export function parseArgs(argv, { values, flags }) {
  const args = {};
  for (let i = 0; i < argv.length; i += 1) {
    const name = argv[i].replace(/^--/, "");
    if (!argv[i].startsWith("--") || (!values.has(name) && !flags.has(name))) {
      throw new Error(`Unknown argument: ${argv[i]}`);
    }
    if (flags.has(name)) {
      args[name] = true;
      continue;
    }
    const value = argv[i + 1];
    if (value === undefined || value.startsWith("--")) throw new Error(`--${name} needs a value`);
    args[name] = value;
    i += 1;
  }
  return args;
}

export function platformKey(platform = process.platform, arch = process.arch) {
  return `${platform}-${arch}`;
}

/** "parakeet:parakeet-tdt-0.6b-v2,whisper:base.en" -> [{engine, model}] */
export function parseEngines(value) {
  return value
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean)
    .map((item) => {
      const [engine, ...model] = item.split(":");
      if (!engine || !model.length || !model.join(":")) throw new Error(`Engine "${item}" must be engine:model`);
      return { engine, model: model.join(":") };
    });
}

/** Local engines the profile has downloaded, from `voicetypr models --json`. */
export function installedLocalEngines(models) {
  const list = Array.isArray(models) ? models : (models.models ?? []);
  return list
    .filter((m) => m.downloaded && LOCAL_ENGINES.has(m.engine))
    .map((m) => ({ engine: m.engine, model: m.name ?? m.id }));
}

export function applies(rule, take, platform) {
  if (rule.engines && !rule.engines.includes(take.engine)) return false;
  if (rule.platforms && !rule.platforms.includes(platform)) return false;
  if (rule.audio_ms_below != null && !(take.audio_ms < rule.audio_ms_below)) return false;
  if (rule.warm_only && take.cold) return false;
  return true;
}

/** The rules this take breaks. A stage a rule names but the take lacks is not a failure. */
export function evaluate(take, rules, platform) {
  const fails = [];
  for (const rule of rules) {
    if (!applies(rule, take, platform)) continue;
    const value = rule.metric === "wer" ? take.wer : take.stages?.[rule.stage];
    if (value == null) continue;
    if (value > rule.max) fails.push({ rule: rule.id, value, max: rule.max });
  }
  return fails;
}

/**
 * One result line from `voicetypr dictate take --json` -> one record with counts
 * and timings only. `expect` is "text" or "cancelled".
 */
export function record({ row, index, result, reference, expect, rules, platform, requested, cold = false }) {
  const text = typeof result.text === "string" ? result.text : null;
  const stages = result.stages ?? {};
  const take = {
    row,
    take: index,
    engine: result.engine ?? requested?.engine ?? null,
    model: result.model ?? requested?.model ?? null,
    cold,
    ended: result.ended ?? result.outcome ?? "failed",
    audio_ms: stages.audio_ms ?? null,
    stages,
    preview_events: result.preview_events ?? 0,
    outcomes: result.outcomes ?? [],
    wall_ms: result.wall_ms ?? null,
    ref_words: words(reference).length,
    hyp_words: text == null ? 0 : words(text).length,
    wer: expect === "text" && text != null ? round(wer(reference, text)) : null,
  };
  const fails = [];
  if (take.ended !== expect) fails.push({ rule: "ended", value: take.ended, expected: expect });
  if (expect === "cancelled" && text != null) fails.push({ rule: "cancelled-take-returned-text" });
  if (requested && result.engine && (result.engine !== requested.engine || result.model !== requested.model)) {
    fails.push({ rule: "engine", value: `${result.engine}:${result.model}`, expected: `${requested.engine}:${requested.model}` });
  }
  if (expect === "text") fails.push(...evaluate(take, rules, platform));
  return { ...take, ok: fails.length === 0, fails };
}

function round(value) {
  return Math.round(value * 1000) / 1000;
}

/** Deterministic PRNG so a soak schedule can be replayed from its seed. */
export function rng(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Gaps (ms) before each soak take after the first: 1 to 15 minutes, until the soak's length is used. */
export function soakGaps(minutes, seed, { minMinutes = 1, maxMinutes = 15 } = {}) {
  const next = rng(seed);
  const total = minutes * 60_000;
  const gaps = [];
  let used = 0;
  for (;;) {
    const gap = Math.round((minMinutes + next() * (maxMinutes - minMinutes)) * 60_000);
    if (used + gap > total) return gaps;
    gaps.push(gap);
    used += gap;
  }
}

export function summary(records) {
  const failed = records.filter((r) => !r.ok);
  return {
    takes: records.length,
    failed: failed.length,
    ok: failed.length === 0,
    rows: [...new Set(records.map((r) => r.row))],
  };
}
