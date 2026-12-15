import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "vitest";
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
  expect(calls[0].args[0]).toBe("polish-eval");
  expect(result.error).toBeNull();
  expect(result.cleaned).toBe(3);
  expect(result.languages).toEqual([
    expect.objectContaining({
      engine: "whisper:large-v3",
      lang: "de",
      expected: 3,
      polished: 2,
      skipped: 0,
      fallback: 1,
      flagged: 2,
      reasons: { number: 1, negation: 1, "language:en": 1, content_lost: 1 },
    }),
  ]);
  expect(result.flagged.map((item) => item.id)).toEqual(["whisper:large-v3:de/1.wav:r1", "whisper:large-v3:de/2.wav:r1"]);
  expect(renderCleanup([result])).toContain("| whisper:large-v3 | de | 3 | 2 | 0 | 1 | 100.0");
});

test("the cleanup and judge keys reach the CLI only through its environment", () => {
  process.env.OPENAI_API_KEY = "sk-test-openai";
  process.env.GROQ_API_KEY = "gsk-test-groq";
  try {
    const { spawn, calls } = fakeCli(three);
    const { outDir, corpusDir } = dirs();
    const [result] = runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["openai:gpt-test"], judge: "groq:judge", spawn });
    expect(calls[0].env.VOICETYPR_AI_API_KEY_OPENAI).toBe("sk-test-openai");
    expect(calls[0].env.VOICETYPR_AI_API_KEY_GROQ).toBe("gsk-test-groq");
    expect(calls[0].args.join(" ")).not.toContain("sk-test");
    expect(JSON.stringify(result) + renderCleanup([result])).not.toContain("sk-test");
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
  expect(again.calls).toHaveLength(0);
  expect(reused.cleaned).toBe(3);
  const changed = fakeCli(three);
  runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], judge: "openai:j", spawn: changed.spawn });
  expect(changed.calls).toHaveLength(1);
});

test("an interrupted cleanup is not scored and runs again next time", () => {
  const { outDir, corpusDir } = dirs();
  const [partial] = runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], spawn: fakeCli(three.slice(0, 2)).spawn });
  expect(partial.error).toBe("polish-eval returned an incomplete recording");
  expect(partial.cleaned).toBe(0);
  const retry = fakeCli(three);
  const [done] = runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["groq:m"], spawn: retry.spawn });
  expect(retry.calls).toHaveLength(1);
  expect(done.cleaned).toBe(3);
});

test("a cleanup that cannot run says why and scores nothing", () => {
  const { spawn } = fakeCli([], { status: 1, stderr: "Polish configuration error: missing_key\n" });
  const [result] = runCleanup({ bin: "voicetypr", ...dirs(), rows, pairs: ["openai:gpt-test"], spawn });
  expect(result.error).toBe("Polish configuration error: missing_key");
  expect(renderCleanup([result])).toContain("0 of 3 transcripts recorded (not run: Polish configuration error: missing_key)");
});

test("an evaluation-only corpus or an out folder inside Git is refused before anything is sent", () => {
  const { outDir, corpusDir } = dirs();
  writeFileSync(join(corpusDir, "corpus-meta.json"), JSON.stringify({ licence: "CDLA-Permissive-2.0 with evaluation-only addendum" }));
  const cli = fakeCli(three);
  expect(() => runCleanup({ bin: "voicetypr", corpusDir, outDir, rows, pairs: ["openai:m"], spawn: cli.spawn })).toThrow(/licence/);
  const inGit = (bin) => (bin === "git" ? { status: 0, stdout: "true\n" } : cli.spawn(bin));
  expect(() => runCleanup({ bin: "voicetypr", ...dirs(), rows, pairs: ["openai:m"], spawn: inGit })).toThrow(/outside every Git worktree/);
  expect(cli.calls).toHaveLength(0);
});
