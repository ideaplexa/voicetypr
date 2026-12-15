import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { renderCleanup, runCleanup } from "./cleanup.mjs";

const rows = [
  { engine: "whisper", model: "large-v3", file: "de/1.wav", rep: 1, lang: "de", status: "OK", text: "Wir kommen nicht vor 14 Uhr" },
  { engine: "whisper", model: "large-v3", file: "de/2.wav", rep: 1, lang: "de", status: "OK", text: "das Treffen ist am Montag und wir sind vorbereitet" },
  { engine: "whisper", model: "large-v3", file: "de/3.wav", rep: 1, lang: "de", status: "OK", text: "ein ganz normaler Satz ohne Zahlen" },
  { engine: "whisper", model: "large-v3", file: "de/4.wav", rep: 1, lang: "de", status: "ERROR", error: "boom" },
];

const dirs = () => ({ corpusDir: mkdtempSync(join(tmpdir(), "corpus-")), outDir: mkdtempSync(join(tmpdir(), "cleanup-")) });

// Stands in for `git` (the out folder is never a worktree here) and for
// `voicetypr polish-eval`, which records one output per golden case.
function fakeCli(outputs, { stderr, status = 0 } = {}) {
  const calls = [];
  const spawn = (bin, args, options) => {
    if (bin === "git") return { status: 128, stdout: "", stderr: "" };
    calls.push({ args, env: options.env });
    if (status !== 0) return { status, stdout: "", stderr };
    const golden = readFileSync(args[args.indexOf("--golden") + 1], "utf8").trim().split("\n").map((line) => JSON.parse(line));
    const record = golden.slice(0, outputs.length).map((item, index) => JSON.stringify({ id: item.id, ...outputs[index] }));
    writeFileSync(args[args.indexOf("--record") + 1], `${record.join("\n")}\n`);
    return { status: 0, stdout: "", stderr: "" };
  };
  return { spawn, calls };
}

const three = [
  { output: "Wir kommen vor 15 Uhr.", outcome: "polished" },
  { output: "The meeting is on Monday and we are prepared.", outcome: "polished" },
  { output: "ein ganz normaler Satz ohne Zahlen", outcome: "fallback_raw" },
];

test("each polished transcript is checked for changed meaning, fallbacks counted apart", () => {
  const { spawn, calls } = fakeCli(three);
  const [result] = runCleanup({ bin: "voicetypr", ...dirs(), rows, pairs: ["openai:gpt-test"], spawn });
  assert.equal(calls[0].args[0], "polish-eval");
  assert.equal(result.error, null);
  assert.equal(result.cleaned, 3);
  assert.equal(result.languages.length, 1);
  const group = result.languages[0];
  assert.equal(group.engine, "whisper:large-v3");
  assert.equal(group.lang, "de");
  assert.equal(group.expected, 3);
  assert.equal(group.polished, 2);
  assert.equal(group.skipped, 0);
  assert.equal(group.fallback, 1);
  assert.equal(group.flagged, 2);
  assert.deepEqual(group.reasons, { number: 1, negation: 1, "language:en": 1, content_lost: 1 });
  assert.deepEqual(result.flagged.map((item) => item.id), ["whisper:large-v3:de/1.wav:r1", "whisper:large-v3:de/2.wav:r1"]);
  assert.ok(renderCleanup([result]).includes("| whisper:large-v3 | de | 3 | 2 | 0 | 1 | 100.0"));
});

test("the cleanup and judge keys reach the CLI only through its environment", () => {
  process.env.OPENAI_API_KEY = "sk-test-openai";
  process.env.GROQ_API_KEY = "gsk-test-groq";
  try {
    const { spawn, calls } = fakeCli(three);
    const { outDir, corpusDir } = dirs();
    const [result] = runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["openai:gpt-test"], judge: "groq:judge", spawn });
    assert.equal(calls[0].env.VOICETYPR_AI_API_KEY_OPENAI, "sk-test-openai");
    assert.equal(calls[0].env.VOICETYPR_AI_API_KEY_GROQ, "gsk-test-groq");
    assert.ok(!calls[0].args.join(" ").includes("sk-test"));
    assert.ok(!(JSON.stringify(result) + renderCleanup([result])).includes("sk-test"));
  } finally {
    delete process.env.OPENAI_API_KEY;
    delete process.env.GROQ_API_KEY;
  }
});

test("a complete recording is reused for the same transcripts and model only", () => {
  const { outDir, corpusDir } = dirs();
  runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], spawn: fakeCli(three).spawn });
  const again = fakeCli([]);
  const [reused] = runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], spawn: again.spawn });
  assert.equal(again.calls.length, 0);
  assert.equal(reused.cleaned, 3);
  const changed = fakeCli(three);
  runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], judge: "openai:j", spawn: changed.spawn });
  assert.equal(changed.calls.length, 1);
});

test("an interrupted cleanup is not scored and runs again next time", () => {
  const { outDir, corpusDir } = dirs();
  const [partial] = runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], spawn: fakeCli(three.slice(0, 2)).spawn });
  assert.equal(partial.error, "polish-eval returned an incomplete recording");
  assert.equal(partial.cleaned, 0);
  const retry = fakeCli(three);
  const [done] = runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], spawn: retry.spawn });
  assert.equal(retry.calls.length, 1);
  assert.equal(done.cleaned, 3);
});

test("a cleanup that cannot run says why and scores nothing", () => {
  const { spawn } = fakeCli([], { status: 1, stderr: "Polish configuration error: missing_key\n" });
  const [result] = runCleanup({ bin: "voicetypr", ...dirs(), rows, pairs: ["openai:gpt-test"], spawn });
  assert.equal(result.error, "Polish configuration error: missing_key");
  assert.ok(renderCleanup([result]).includes("0 of 3 transcripts recorded (not run: Polish configuration error: missing_key)"));
});

test("an evaluation-only corpus or an out folder inside Git is refused before anything is sent", () => {
  const { outDir, corpusDir } = dirs();
  writeFileSync(join(corpusDir, "corpus-meta.json"), JSON.stringify({ licence: "CDLA-Permissive-2.0 with evaluation-only addendum" }));
  const cli = fakeCli(three);
  assert.throws(() => runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["openai:m"], spawn: cli.spawn }), /licence/);
  const inGit = (bin) => (bin === "git" ? { status: 0, stdout: "true\n" } : cli.spawn(bin));
  assert.throws(() => runCleanup({ bin: "voicetypr", ...dirs(), rows, pairs: ["openai:m"], spawn: inGit }), /outside every Git worktree/);
  assert.equal(cli.calls.length, 0);
});
