import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { evaluate, installedLocalEngines, parseEngines, record, soakGaps } from "./lib.mjs";

const rules = JSON.parse(readFileSync(new URL("./bounds.json", import.meta.url), "utf8")).rules;
const reference = "CONCORD RETURNED TO ITS PLACE AMIDST THE TENTS";

function result(overrides = {}) {
  return {
    ended: "text",
    engine: "parakeet",
    model: "parakeet-tdt-0.6b-v2",
    text: "Concord returned to its place amidst the tents.",
    stages: { audio_ms: 5300, inference_ms: 90, stop_to_text_ms: 420 },
    ...overrides,
  };
}

test("a 15 s inference stall on a short Apple silicon take fails, the same take on a runner does not", () => {
  const stalled = result({ stages: { audio_ms: 18_000, inference_ms: 15_457, stop_to_text_ms: 15_800 } });
  const mac = record({ row: "idle", index: 1, result: stalled, reference, expect: "text", rules, platform: "darwin-arm64" });
  assert.equal(mac.ok, false);
  assert.deepEqual(mac.fails.map((f) => f.rule), ["inference-under-1s", "stop-to-text-under-3s"]);
  assert.equal(record({ row: "idle", index: 1, result: stalled, reference, expect: "text", rules, platform: "win32-x64" }).ok, true);
});

test("takes over 60 s and cloud engines are outside the local inference bound", () => {
  const long = result({ stages: { audio_ms: 69_000, inference_ms: 2_400 } });
  assert.deepEqual(evaluate({ ...long, engine: "parakeet", audio_ms: 69_000 }, rules, "darwin-arm64"), []);
  assert.deepEqual(evaluate({ engine: "soniox", audio_ms: 5000, stages: { inference_ms: 2_400 } }, rules, "darwin-arm64"), []);
});

test("a record keeps counts and timings and never the text", () => {
  const line = record({ row: "single", index: 0, result: result(), reference, expect: "text", rules, platform: "darwin-arm64" });
  assert.equal(line.ok, true);
  assert.equal(line.wer, 0);
  assert.equal(line.ref_words, 8);
  assert.equal(line.hyp_words, 8);
  assert.equal(JSON.stringify(line).toLowerCase().includes("concord"), false);
});

test("a cancelled take must end cancelled with no text", () => {
  const cancelled = { ended: "cancelled", text: null, stages: {} };
  assert.equal(record({ row: "cancel", index: 0, result: cancelled, reference, expect: "cancelled", rules, platform: "darwin-arm64" }).ok, true);
  const leaked = record({ row: "cancel", index: 0, result: { ...cancelled, ended: "text", text: "x" }, reference, expect: "cancelled", rules, platform: "darwin-arm64" });
  assert.deepEqual(leaked.fails.map((f) => f.rule), ["ended", "cancelled-take-returned-text"]);
});

test("a refused take fails with its reason", () => {
  const line = record({ row: "single", index: 0, result: { outcome: "cli_dictation_off", ok: false }, reference, expect: "text", rules, platform: "darwin-arm64" });
  assert.equal(line.ended, "cli_dictation_off");
  assert.equal(line.ok, false);
});

test("a soak schedule waits 1 to 15 minutes between takes and fits its hour", () => {
  const gaps = soakGaps(60, 7);
  assert.ok(gaps.length >= 3);
  assert.ok(gaps.every((g) => g >= 60_000 && g <= 15 * 60_000));
  assert.ok(gaps.reduce((a, b) => a + b, 0) <= 60 * 60_000);
  assert.deepEqual(soakGaps(60, 7), gaps);
});

test("engines come from a list or from the downloaded local models", () => {
  assert.deepEqual(parseEngines("parakeet:parakeet-tdt-0.6b-v2, whisper:base.en"), [
    { engine: "parakeet", model: "parakeet-tdt-0.6b-v2" },
    { engine: "whisper", model: "base.en" },
  ]);
  assert.throws(() => parseEngines("whisper"));
  const models = { models: [
    { name: "base.en", engine: "whisper", downloaded: true },
    { name: "large-v3", engine: "whisper", downloaded: false },
    { name: "stt-rt-v6", engine: "soniox", downloaded: true },
  ] };
  assert.deepEqual(installedLocalEngines(models), [{ engine: "whisper", model: "base.en" }]);
});

test("a cold first take skips the latency bounds but not the transcript check", () => {
  const loading = result({ stages: { audio_ms: 6_400, inference_ms: 80_818, stop_to_text_ms: 81_143 } });
  const cold = record({ row: "single", index: 0, result: loading, reference, expect: "text", rules, platform: "darwin-arm64", cold: true });
  assert.equal(cold.ok, true);
  assert.equal(cold.cold, true);
  const wrong = record({ row: "single", index: 0, result: { ...loading, text: "nothing like it" }, reference, expect: "text", rules, platform: "darwin-arm64", cold: true });
  assert.deepEqual(wrong.fails.map((f) => f.rule), ["wer"]);
  assert.equal(record({ row: "single", index: 1, result: loading, reference, expect: "text", rules, platform: "darwin-arm64" }).ok, false);
});

test("a take that ran on another engine than requested fails", () => {
  const line = record({ row: "single", index: 0, result: result({ engine: "soniox", model: "stt-rt" }), reference, expect: "text", rules, platform: "darwin-arm64", requested: { engine: "parakeet", model: "parakeet-tdt-0.6b-v2" } });
  assert.deepEqual(line.fails.map((f) => f.rule), ["engine"]);
  assert.equal(record({ row: "single", index: 0, result: result(), reference, expect: "text", rules, platform: "darwin-arm64", requested: { engine: "parakeet", model: "parakeet-tdt-0.6b-v2" } }).ok, true);
});
