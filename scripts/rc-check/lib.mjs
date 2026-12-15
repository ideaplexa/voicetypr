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

export const ROWS = ["single", "back-to-back", "cancel", "long", "idle", "soak", "fault-disk", "fault-hang"];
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
 * How a take ended, by class: text, failed (an engine failure, a kept take) or
 * ended (a refusal, a start that failed, nothing heard). A take the user sees
 * end twice (text and a kept card, say) has more than one.
 */
export function finals(result) {
  const classes = new Set();
  if (typeof result.text === "string") classes.add("text");
  if (result.ended === "cancelled") classes.add("cancelled");
  for (const kind of result.outcomes ?? []) {
    const head = kind.split(".")[0];
    if (head === "kept" || head === "transcribe_failed") classes.add("failed");
    if (head === "refused" || head === "start_failed" || head === "nothing_heard") classes.add("ended");
  }
  return [...classes];
}

/** Fails for a fault take: exactly one terminal outcome, and the audio the file kept. */
export function faultChecks(result, { fileMs, toleranceMs = 25 } = {}) {
  const fails = [];
  const ended = finals(result);
  const deliveries = typeof result.text === "string" ? 1 : 0;
  if (ended.length !== 1 || (result.deliveries ?? deliveries) !== deliveries ||
      (result.outcomes ?? []).some((k) => k.startsWith("delivered."))) {
    fails.push({ rule: "one-terminal-outcome", value: ended });
  }
  if (fileMs != null) {
    const kept = result.stages?.file_audio_ms;
    if (kept == null || Math.abs(kept - fileMs) > toleranceMs) {
      fails.push({ rule: "file-coverage", value: kept ?? null, expected: fileMs });
    }
  }
  return fails;
}

/**
 * Stop-result outcomes that tell the user a take lost audio: the disk filled
 * (or was full at the start), or the write failed for another reason.
 */
export const LOSS_OUTCOMES = [
  "note.disk_full",
  "note.write_failed",
  "refused.disk_full",
  "kept.incomplete.disk_full",
  "kept.incomplete.write_failed",
];

export function feedSamples(header) {
  if (header.toString("ascii", 0, 4) !== "fLaC" || (header[4] & 127) !== 0) throw new Error("Missing FLAC STREAMINFO");
  const info = header.readBigUInt64BE(18);
  const count = Number(info & 0xfffffffffn);
  if (info >> 44n !== 16000n || !count) throw new Error("Unexpected FLAC sample rate or length");
  return count * 3;
}

export function lossChecks(result, { fedMs, fedSamples = Math.round(fedMs * 48), fragment, loss }) {
  const { fed_samples, file_samples, matched_samples } = result.stages ?? {};
  const complete = fedSamples > 0 && fed_samples === fedSamples && matched_samples === fedSamples && file_samples >= fedSamples;
  if (complete && !fragment) return [];
  const file = result.stages?.file_audio_ms;
  const outcomes = result.outcomes ?? [];
  const fails = [];
  if (fragment && (fed_samples !== fedSamples || file_samples !== fragment || matched_samples !== fragment)) {
    fails.push({ rule: "prefix-samples", value: matched_samples ?? null, expected: fragment });
  }
  if (result.ended === "text" || result.deliveries > 0 || typeof result.text === "string" || outcomes.some((k) => k.startsWith("delivered."))) {
    fails.push({ rule: "prefix-delivered", value: file ?? null, expected: fedMs });
  }
  if (outcomes.filter((k) => LOSS_OUTCOMES.includes(k)).length !== 1 || (loss && !outcomes.includes(loss))) {
    fails.push({ rule: "loss-not-stated", value: outcomes });
  }
  return fails;
}

/** Fails unless `entries` is one incomplete kept take, retry-ready, holding `fileMs`. */
export function fragmentChecks(entries, { fileMs, toleranceMs = 25, generation }) {
  const shape = entries.map(({ kind, retry_ready, audio_ms, remaining_ms }) => ({ kind, retry_ready, audio_ms, remaining_ms }));
  const [k] = entries;
  const ok =
    entries.length === 1 &&
    (generation === undefined || (generation != null && k.take === generation)) &&
    k.kind === "incomplete" &&
    k.retry_ready === true &&
    k.audio_ms != null &&
    Math.abs(k.audio_ms - fileMs) <= toleranceMs;
  return ok ? [] : [{ rule: "kept-incomplete", value: shape, expected: { kind: "incomplete", retry_ready: true, audio_ms: fileMs } }];
}

const DIGITS = ["zulu", "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india"];

/** The take length the test sidecar spelt into its text ("marker bravo charlie" is 23 s). */
export function markerSeconds(text) {
  const [head, ...rest] = words(text ?? "");
  if (head !== "marker" || rest.length === 0 || rest.some((w) => !DIGITS.includes(w))) return null;
  return Number(rest.map((w) => DIGITS.indexOf(w)).join(""));
}

/**
 * Fails for a take on the test sidecar: one terminal outcome, text (if any)
 * that belongs to this take and no other, and the wait after the stop.
 */
export function hangChecks(result, { stopToTextMs } = {}) {
  const fails = faultChecks(result);
  if (typeof result.text === "string") {
    const said = markerSeconds(result.text);
    const audio = result.stages?.audio_ms;
    if (said == null || audio == null || Math.abs(said - audio / 1000) > 1) {
      fails.push({ rule: "own-text", value: said, expected: audio == null ? null : Math.round(audio / 1000) });
    }
  }
  const waited = result.stages?.stop_to_text_ms;
  if (stopToTextMs != null && (waited == null || waited > stopToTextMs)) {
    fails.push({ rule: "stop-to-text", value: waited ?? null, limit: stopToTextMs });
  }
  return fails;
}

export function record({ row, index, result, reference, expect, rules, platform, requested, cold = false, extra = [] }) {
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
    wer: expect === "text" && text != null && reference ? round(wer(reference, text)) : null,
  };
  const fails = [];
  if (![expect].flat().includes(take.ended)) fails.push({ rule: "ended", value: take.ended, expected: expect });
  if (expect === "cancelled" && text != null) fails.push({ rule: "cancelled-take-returned-text" });
  if (requested && result.engine && (result.engine !== requested.engine || result.model !== requested.model)) {
    fails.push({ rule: "engine", value: `${result.engine}:${result.model}`, expected: `${requested.engine}:${requested.model}` });
  }
  if (expect === "text") fails.push(...evaluate(take, rules, platform));
  fails.push(...extra);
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
