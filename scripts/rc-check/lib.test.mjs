import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { evaluate, faultChecks, feedSamples, finals, hangChecks, installedLocalEngines, markerSeconds, lossChecks, fragmentChecks, parseEngines, record, soakGaps } from "./lib.mjs";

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

test("a take that ends twice (text and a kept card) breaks the one-outcome rule", () => {
  assert.deepEqual(finals(result()), ["text"]);
  assert.deepEqual(finals({ outcomes: ["transcribe_failed.transcribe_failed", "kept.recovery"] }), ["failed"]);
  assert.deepEqual(faultChecks(result({ outcomes: ["kept.integrity"] })).map((f) => f.rule), ["one-terminal-outcome"]);
  assert.deepEqual(faultChecks({ outcomes: [] }).map((f) => f.rule), ["one-terminal-outcome"]);
  assert.deepEqual(faultChecks({ ended: "cancelled", deliveries: 0 }), []);
  assert.deepEqual(faultChecks(result({ deliveries: 2 })).map((f) => f.rule), ["one-terminal-outcome"]);
});

test("a disk fault 15 s in must leave exactly 15 s in the file", () => {
  const salvaged = result({ stages: { audio_ms: 15_200, file_audio_ms: 15_000 } });
  assert.deepEqual(faultChecks(salvaged, { fileMs: 15_000 }), []);
  const lost = { ended: "no_text", outcomes: ["kept.integrity"], stages: { audio_ms: 117_400 } };
  assert.deepEqual(faultChecks(lost, { fileMs: 15_000 }).map((f) => f.rule), ["file-coverage"]);
});

test("a reply that belongs to another take fails the hang row", () => {
  assert.equal(markerSeconds("Marker bravo charlie."), 23);
  assert.equal(markerSeconds("hello there"), null);
  const own = result({ text: "Marker foxtrot.", stages: { audio_ms: 5_850, stop_to_text_ms: 300 } });
  assert.deepEqual(hangChecks(own, { stopToTextMs: 4_000 }), []);
  const stale = result({ text: "Marker bravo charlie.", stages: { audio_ms: 5_850 } });
  assert.deepEqual(hangChecks(stale).map((f) => f.rule), ["own-text"]);
  const stalled = result({ text: "Marker bravo charlie.", stages: { audio_ms: 23_320, stop_to_text_ms: 16_400 } });
  assert.deepEqual(hangChecks(stalled, { stopToTextMs: 4_000 }).map((f) => f.rule), ["stop-to-text"]);
});

test("truncated text with a kept take and an ordinary success fails", () => {
  const fedMs = 117_400;
  const truncated = {
    ended: "text",
    text: "the first fifteen seconds",
    outcomes: ["delivered.text", "kept.recovery"],
    stages: { audio_ms: 117_400, file_audio_ms: 15_000 },
  };
  assert.deepEqual(lossChecks(truncated, { fedMs }).map((f) => f.rule), ["prefix-delivered", "loss-not-stated"]);
  // Saying so does not make delivering a prefix right.
  const stated = { ...truncated, outcomes: ["note.write_failed", "delivered.text"] };
  assert.deepEqual(lossChecks(stated, { fedMs }).map((f) => f.rule), ["prefix-delivered"]);
  // The app's own length is no proof of coverage: only the fed audio is.
  const selfReported = { ...truncated, stages: { audio_ms: 15_000, file_audio_ms: 15_000 } };
  assert.deepEqual(lossChecks(selfReported, { fedMs }).map((f) => f.rule), ["prefix-delivered", "loss-not-stated"]);
  // Short by 230 ms is short.
  const nearly = { ...truncated, outcomes: ["delivered.text"], stages: { audio_ms: 5_330, file_audio_ms: 5_100 } };
  assert.deepEqual(lossChecks(nearly, { fedMs: 5_030 }).map((f) => f.rule), ["prefix-delivered", "loss-not-stated"]);
  const right = { ended: "no_text", outcomes: ["note.write_failed", "kept.recovery"], stages: { audio_ms: 117_400, file_audio_ms: 15_000 } };
  assert.deepEqual(lossChecks(right, { fedMs }), []);
  const fed = fedMs * 48;
  const complete = { ...truncated, outcomes: [], stages: { file_audio_ms: 117_950, fed_samples: fed, file_samples: fed + 26_400, matched_samples: fed } };
  assert.deepEqual(lossChecks(complete, { fedMs }), []);
  const gap = { ...complete, stages: { ...complete.stages, matched_samples: fed - 1 } };
  assert.deepEqual(lossChecks(gap, { fedMs }).map((f) => f.rule), ["prefix-delivered", "loss-not-stated"]);
  const fragment = { ...right, stages: { fed_samples: fed, file_samples: 720_000, matched_samples: 720_000 } };
  const rule = { fedMs, fragment: 720_000, loss: "note.write_failed" };
  assert.deepEqual(lossChecks(fragment, rule), []);
  assert.deepEqual(lossChecks(complete, rule).map((f) => f.rule), ["prefix-samples", "prefix-delivered", "loss-not-stated"]);
  const keptDiskFull = {
    ended: "no_text",
    outcomes: ["kept.incomplete.disk_full"],
    stages: { audio_ms: 15_020, file_audio_ms: 15_000, fed_samples: fed, file_samples: 720_000, matched_samples: 720_000 },
  };
  assert.deepEqual(faultChecks(keptDiskFull, { fileMs: 15_000 }), []);
  assert.deepEqual(lossChecks(keptDiskFull, { fedMs, fragment: 720_000, loss: "kept.incomplete.disk_full" }), []);
  assert.deepEqual(lossChecks(keptDiskFull, { fedMs, fragment: 720_000, loss: "kept.incomplete.write_failed" }).map((f) => f.rule), ["loss-not-stated"]);
});

test("the pinned FLAC sample count sets the 48 kHz feed length", () => {
  const header = Buffer.alloc(42);
  header.write("fLaC");
  header.writeBigUInt64BE((16_000n << 44n) | 80_481n, 18);
  assert.equal(feedSamples(header), 241_443);
});

test("the kept fragment must be one retry-ready incomplete take of the right length", () => {
  const good = { kind: "incomplete", retry_ready: true, audio_ms: 15_010, remaining_ms: 1 };
  assert.deepEqual(fragmentChecks([good], { fileMs: 15_000 }), []);
  assert.equal(fragmentChecks([{ ...good, take: 7 }], { fileMs: 15_000, generation: 8 }).length, 1);
  for (const bad of [[], [good, good], [{ ...good, kind: "integrity" }], [{ ...good, retry_ready: false }], [{ ...good, audio_ms: 14_000 }]]) {
    assert.equal(fragmentChecks(bad, { fileMs: 15_000 }).length, 1);
  }
});
