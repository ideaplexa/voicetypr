import { test } from "node:test";
import assert from "node:assert/strict";
import { validateRun, validateRunPair } from "./run-validation.mjs";

const manifest = Array.from({ length: 100 }, (_, id) => ({ id, file: `${id}.wav`, lang: "en" }));
const run = (decoder, backend = "metal") => manifest.map((r) => ({
  ...r, decoder, backend, status: "OK", tokens: [1, 2],
  model: "parakeet-tdt-0.6b-v3-f16",
  model_sha256: "833bffc9513b2cae867ee9e51633cfd11e4d51aaa5597c8ac02159385a2b426f",
  audio_sha256: "a".repeat(64),
}));

test("requires independent decoders on the exact model and clips", () => {
  assert.doesNotThrow(() => validateRunPair(manifest, run("rust"), run("native"), "decoder"));
  assert.throws(() => validateRunPair(manifest, run("rust"), run("rust"), "decoder"));
  for (const field of ["file", "lang", "model_sha256"]) {
    const changed = run("native");
    changed[0][field] = "different";
    assert.throws(() => validateRunPair(manifest, run("rust"), changed, "decoder"));
  }
  const repeated = run("native");
  repeated[99] = repeated[0];
  assert.throws(() => validateRunPair(manifest, run("rust"), repeated, "decoder"));
  const changedAudio = run("native");
  changedAudio[0].audio_sha256 = "b".repeat(64);
  assert.throws(() => validateRunPair(manifest, run("rust"), changedAudio, "decoder"));
});

test("product WER can validate one run without a native result", () => {
  assert.doesNotThrow(() => validateRun(manifest, run("rust")));
  assert.throws(() => validateRun(manifest, run("rust").slice(1)));
});

test("backend parity is an explicit different comparison", () => {
  assert.doesNotThrow(() => validateRunPair(manifest, run("rust", "cpu"), run("rust"), "backend"));
  assert.throws(() => validateRunPair(manifest, run("rust", "cpu"), run("native"), "backend"));
  assert.throws(() => validateRunPair(manifest, run("rust"), run("rust"), "backend"));
});
