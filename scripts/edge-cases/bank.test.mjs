import { mkdtempSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "vitest";
import { IMPORTED, addCase, caseErrors, classifyStt, goldenRows, importCases, loadBank, refuseInsideGit, toJsonl, trainingPairs, writeScoreboardCorpus } from "./bank.mjs";

const notGit = () => ({ status: 128, stdout: "", stderr: "fatal: not a git repository (or any of the parent directories): .git\n" });

test("the committed bank is valid and imported.jsonl matches its sources", () => {
  const { cases, errors } = loadBank();
  expect(errors).toEqual([]);
  expect(cases.length).toBeGreaterThan(2000);
  expect(readFileSync(IMPORTED, "utf8").replace(/\r\n/g, "\n")).toBe(toJsonl(importCases()));
});

test("a case that breaks the format is refused without echoing its text", () => {
  const secret = "my private dictation";
  const errors = caseErrors({ id: "x", stage: "polish_guard", language: "en", class: "good_edit", source: "fixes", input: secret, candidate: "b", expected: "c" });
  expect(errors).toEqual(["polish_guard expects the input or the candidate"]);
  expect(caseErrors({ id: "x", stage: "stt", language: "en", class: "numbers", source: "fleurs", audio: "private:" + "a".repeat(64) + ".wav", engine: "e:m", expected: secret })).toContain(
    "public cases have no private audio",
  );
  expect(caseErrors({ id: "x", stage: "stt", language: "en", class: "numbers", source: "private", audio: "private:" + "a".repeat(64) + ".wav", engine: "e:m", expected: "t" })).toContain(
    "private cases need recording consent",
  );
  expect(caseErrors({ id: "x", stage: "polish", language: "en", class: "skip_decision", source: "golden", input: "hello", expect: {}, polish: { style: "clean", safe_to_skip: "yes" } })).toContain(
    "polish.safe_to_skip must be boolean",
  );
  expect(errors.join(" ")).not.toContain(secret);
});

test("engine errors are classified by what changed", () => {
  expect(classifyStt("Hello, world.", "hello world")).toBe("punctuation_casing");
  expect(classifyStt("We met in 1998 there.", "We met in 1989 there.")).toBe("numbers");
  expect(classifyStt("Then Mary called us back.", "Then marry called us back.")).toBe("names");
  expect(classifyStt("Then we called back.", "Then we fall back.")).toBe("misheard_words");
  expect(classifyStt("Then we called Ottawa back.", "Then we called a toward back.")).toBe("names");
  expect(classifyStt("Dann rief der Bauer an.", "Dann rief der Bauch an.", "de")).toBe("misheard_words");
  expect(classifyStt("one two three four five six seven eight nine ten", "one two three")).toBe("dropped_words");
});

test("public sources never become training pairs; consented private cases do", () => {
  const { cases } = loadBank();
  expect(trainingPairs(cases)).toEqual([]);
  const consented = { id: "private/a/e:m", stage: "stt", language: "de", class: "punctuation_casing", source: "private", audio: "private:" + "a".repeat(64) + ".wav", engine: "e:m", observed: "hallo welt", expected: "Hallo Welt.", consent: { recording: true, training: true } };
  const refused = { ...consented, id: "private/b/e:m", consent: { recording: true, training: false } };
  const misheard = { ...consented, id: "private/c/e:m", class: "misheard_words" };
  const mislabelled = { ...consented, id: "private/d/e:m", observed: "hallo wald" };
  expect(trainingPairs([consented, refused, misheard, mislabelled])).toEqual([{ id: "private/a/e:m", language: "de", class: "stt/punctuation_casing", input: "hallo welt", target: "Hallo Welt." }]);
});

test("polish cases export as a golden file polish-eval reads", () => {
  const rows = goldenRows(loadBank().cases);
  expect(rows).toHaveLength(246);
  expect(Object.keys(rows[0])).toEqual(["id", "input", "style", "language", "tags", "expect"]);
  expect(rows.filter((row) => typeof row.safe_to_skip === "boolean")).toHaveLength(34);
});

test("a recording enters the private bank once, stored by its hash", () => {
  const bank = mkdtempSync(join(tmpdir(), "bank-"));
  const recording = join(mkdtempSync(join(tmpdir(), "rec-")), "take.wav");
  writeFileSync(recording, "RIFF fake audio");
  const add = () => addCase({ bank, recording, language: "en", className: "names", engine: "whisper:large-v3", expected: "Call Zorvi.", observed: "call zorby", trainingConsent: false }, notGit);
  const id = add();
  expect(id).toMatch(/^private\/[0-9a-f]{16}\/whisper:large-v3$/);
  expect(() => add()).toThrow(/already in the bank/);
  const { cases, errors } = loadBank({ bank });
  expect(errors).toEqual([]);
  expect(cases.at(-1)).toMatchObject({ id, consent: { recording: true, training: false } });
  expect(readFileSync(join(bank, "cases.jsonl"), "utf8")).not.toContain(recording);
  const out = mkdtempSync(join(tmpdir(), "score-"));
  expect(writeScoreboardCorpus(cases, { out, bank })).toBe(1);
  expect(JSON.parse(readFileSync(join(out, "corpus-meta.json"), "utf8")).licence).toMatch(/evaluation-only/);
});

test("the bank refuses a folder or an existing file inside a Git worktree", () => {
  expect(() => refuseInsideGit(IMPORTED, "--out")).toThrow(/outside every Git worktree/);
  const link = join(mkdtempSync(join(tmpdir(), "link-")), "pool.jsonl");
  symlinkSync(join(IMPORTED, "..", "not-yet-there.jsonl"), link);
  expect(() => refuseInsideGit(link, "--out")).toThrow(/outside every Git worktree/);
  expect(() => refuseInsideGit(join(tmpdir(), "bank-out", "pairs.jsonl"), "--out")).not.toThrow();
  expect(() => refuseInsideGit("/somewhere", "--out", () => ({ error: new Error("spawn git ENOENT") }))).toThrow(/Git could not check/);
  expect(() => refuseInsideGit("/somewhere", "--out", () => ({ status: 128, stdout: "", stderr: "fatal: detected dubious ownership" }))).toThrow(/Git could not check/);
  const inGit = () => ({ status: 0, stdout: "true\n", stderr: "" });
  expect(() => addCase({ bank: "/somewhere", recording: "x.wav", language: "en", className: "names", engine: "e:m", expected: "t", trainingConsent: false }, inGit)).toThrow(/outside every Git worktree/);
});
