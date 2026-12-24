// The edge-case bank: every situation where dictation or Polish went wrong,
// in one format, consumed three ways (regression test, scoreboard row,
// training pair). Format and rules: perf-corpus/edge-cases/README.md.
//
// Text-only cases from invented text and licensed public sets live in
// perf-corpus/edge-cases/. Cases with a private recording live in a bank
// folder outside every Git worktree (plan 084). Commands print case ids and
// counts only, never transcript text, audio or paths.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, lstatSync, mkdirSync, readFileSync, readlinkSync, realpathSync, renameSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const PUBLIC_DIR = join(REPO, "perf-corpus/edge-cases");
export const IMPORTED = join(PUBLIC_DIR, "imported.jsonl");
export const PUBLIC_FILES = ["imported.jsonl", "fixes.jsonl"];

// An error whose message is safe to print: it names no text, audio or path.
export class BankError extends Error {}

// What each source may be used for. These public sources are what Polish and
// the engines are measured on, so they never become training pairs (plan 084:
// no eval leakage). Private cases follow their own training consent.
export const SOURCES = {
  fleurs: { licence: "CC-BY-4.0", training: false },
  golden: { licence: "invented for Voicetypr", training: false },
  controls: { licence: "invented for Voicetypr", training: false },
  fixes: { licence: "invented for Voicetypr", training: false },
  private: { licence: "consented recording", training: "consent" },
};

export const CLASSES = {
  stt: ["punctuation_casing", "numbers", "names", "dropped_words", "misheard_words"],
  polish: [
    "fillers",
    "self_corrections",
    "lists_formatting",
    "numbers_dates_times",
    "names_jargon_identifiers",
    "code_switching",
    "already_clean",
    "short_utterances",
    "questions",
    "injections",
    "per_style",
    "skip_decision",
  ],
  polish_guard: ["changed_number", "changed_negation", "changed_language", "changed_sentences", "dropped_words", "added_words", "similar_word", "good_edit"],
  spoken_punctuation: ["mark_name_as_word", "dictated_command", "recognizer_commas"],
  no_speech: ["non_speech_token", "speech"],
};

const ID = /^[A-Za-z0-9_.:/-]{1,160}$/;
const LANGUAGE = /^[a-z]{2,3}$/;
const PRIVATE_AUDIO = /^private:[0-9a-f]{64}\.(wav|flac|mp3|m4a|ogg)$/;
const FLEURS_AUDIO = /^fleurs:[a-z]{2,3}\/[A-Za-z0-9_-]+\.wav$/;
const FIELDS = new Set([
  "id",
  "stage",
  "language",
  "class",
  "source",
  "audio",
  "engine",
  "input",
  "candidate",
  "observed",
  "expected",
  "expect",
  "polish",
  "consent",
]);

// Problems with one case, named by field; never echoes its text.
export function caseErrors(item) {
  const errors = [];
  const need = (ok, message) => ok || errors.push(message);
  const isText = (value) => typeof value === "string";
  if (!item || typeof item !== "object" || Array.isArray(item)) return ["a case is a JSON object"];
  for (const key of Object.keys(item)) need(FIELDS.has(key), "unknown field " + (/^[a-z_]{1,20}$/.test(key) ? key : "(name withheld)"));
  need(isText(item.id) && ID.test(item.id), "id must be a simple label");
  need(Object.hasOwn(CLASSES, item.stage), "unknown stage");
  need(isText(item.language) && LANGUAGE.test(item.language), "language must be an ISO 639 code");
  need(Object.hasOwn(SOURCES, item.source), "unknown source");
  need(CLASSES[item.stage]?.includes(item.class), "class is not one of the stage's classes");
  if (item.observed !== undefined) need(isText(item.observed), "observed must be text");
  if (item.engine !== undefined) need(isText(item.engine) && ID.test(item.engine), "engine must be a simple label");
  switch (item.stage) {
    case "stt":
      need(isText(item.audio), "stt needs audio");
      need(isText(item.engine), "stt needs engine");
      need(item.input === undefined, "stt takes audio, not input");
      need(isText(item.expected), "stt needs expected");
      break;
    case "polish":
      need(isText(item.input), "polish needs input");
      need(item.expect !== null && typeof item.expect === "object" && !Array.isArray(item.expect), "polish needs expect");
      need(item.expected === undefined, "polish uses expect, not expected");
      need(isText(item.polish?.style), "polish needs polish.style");
      if (item.polish?.safe_to_skip !== undefined) {
        need(typeof item.polish.safe_to_skip === "boolean", "polish.safe_to_skip must be boolean");
      }
      break;
    case "polish_guard":
      need(isText(item.input) && isText(item.candidate), "polish_guard needs input and candidate");
      need(item.expected === item.input || item.expected === item.candidate, "polish_guard expects the input or the candidate");
      break;
    case "spoken_punctuation":
      need(isText(item.input) && isText(item.expected), "spoken_punctuation needs input and expected");
      break;
    case "no_speech":
      need(isText(item.input), "no_speech needs input");
      need(item.expected === "" || item.expected === item.input, "no_speech expects nothing or the input");
      break;
  }
  if (item.stage !== "polish") need(item.expect === undefined && item.polish === undefined, "expect and polish are for polish cases");
  if (item.stage !== "polish_guard") need(item.candidate === undefined, "candidate is for polish_guard cases");
  if (item.audio !== undefined) need(isText(item.audio) && (FLEURS_AUDIO.test(item.audio) || PRIVATE_AUDIO.test(item.audio)), "audio is fleurs:<lang>/<file>.wav or private:<sha256>.<ext>");
  if (item.source === "private") {
    need(item.consent?.recording === true, "private cases need recording consent");
    need(typeof item.consent?.training === "boolean", "private cases state training consent");
    need(item.audio === undefined || PRIVATE_AUDIO.test(item.audio), "private audio is private:<sha256>.<ext>");
  } else {
    need(item.consent === undefined, "consent is for private cases");
    need(!isText(item.audio) || !item.audio.startsWith("private:"), "public cases have no private audio");
  }
  return errors;
}

// Parses JSONL; errors name the line, never its contents.
export function parseCases(text, label) {
  const cases = [];
  const errors = [];
  text.split(/\r?\n/).forEach((line, index) => {
    if (!line.trim()) return;
    let item;
    try {
      item = JSON.parse(line);
    } catch {
      errors.push(label + ":" + (index + 1) + ": malformed JSON");
      return;
    }
    for (const error of caseErrors(item)) errors.push(label + ":" + (index + 1) + ": " + error);
    cases.push(item);
  });
  return { cases, errors };
}

export function loadBank({ bank } = {}) {
  const files = PUBLIC_FILES.map((name) => [name, join(PUBLIC_DIR, name)]);
  if (bank) {
    refuseInsideGit(bank, "--bank");
    files.push(["bank", join(bank, "cases.jsonl")]);
  }
  const all = [];
  const errors = [];
  for (const [label, path] of files) {
    if (!existsSync(path)) {
      if (label === "bank") errors.push("the bank has no cases.jsonl");
      continue;
    }
    const parsed = parseCases(readFileSync(path, "utf8"), label);
    all.push(...parsed.cases);
    errors.push(...parsed.errors);
  }
  const seen = new Set();
  for (const item of all) {
    if (seen.has(item.id)) errors.push("duplicate id " + (ID.test(item.id) ? item.id : "(malformed)"));
    seen.add(item.id);
  }
  return { cases: all, errors };
}

const words = (text) =>
  text
    .normalize("NFC")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .split(" ")
    .filter(Boolean);

function missing(from, against) {
  const pool = new Map();
  for (const word of against) pool.set(word, (pool.get(word) || 0) + 1);
  return from.filter((word) => {
    const left = pool.get(word) || 0;
    if (left === 0) return true;
    pool.set(word, left - 1);
    return false;
  });
}

// A mechanical first guess at what an engine got wrong, in this order: only
// punctuation or case; under 70% of the words left; a number; a name (a word
// capitalised mid-sentence in the reference, except in German, which
// capitalises every noun); any other word.
export function classifyStt(reference, output, language) {
  const ref = words(reference);
  const out = words(output);
  if (ref.join(" ") === out.join(" ")) return "punctuation_casing";
  if (out.length < ref.length * 0.7) return "dropped_words";
  const lost = missing(ref, out);
  const gained = missing(out, ref);
  if ([...lost, ...gained].some((word) => /\p{N}/u.test(word))) return "numbers";
  const names = new Set(
    reference
      .split(/\s+/)
      .slice(1)
      .map((token) => token.replace(/^[^\p{L}]+|[^\p{L}\p{N}]+$/gu, ""))
      .filter((token) => /^\p{Lu}/u.test(token))
      .flatMap(words),
  );
  if (language !== "de" && lost.some((word) => names.has(word))) return "names";
  return "misheard_words";
}

const readJsonl = (path) =>
  readFileSync(path, "utf8")
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line));

// imported.jsonl, rebuilt from the corpora the repo already has.
export function importCases() {
  const cases = [];
  const clips = JSON.parse(readFileSync(join(REPO, "scripts/real-speech/fleurs-clips.json"), "utf8")).clips;
  const fileOf = new Map(Object.entries(clips).flatMap(([lang, list]) => list.map((clip) => [lang + "/" + clip.sentence_id, clip.file])));
  for (const sentence of readJsonl(join(REPO, "perf-corpus/real-speech/fleurs-replay.jsonl"))) {
    for (const [engine, output] of Object.entries(sentence.outputs).toSorted(([a], [b]) => a.localeCompare(b))) {
      if (output === sentence.reference) continue;
      cases.push({
        id: "fleurs/" + sentence.id + "/" + engine,
        stage: "stt",
        language: sentence.lang,
        class: classifyStt(sentence.reference, output, sentence.lang),
        source: "fleurs",
        audio: "fleurs:" + sentence.lang + "/" + fileOf.get(sentence.id),
        engine,
        observed: output,
        expected: sentence.reference,
      });
    }
  }
  for (const item of readJsonl(join(REPO, "perf-corpus/polish/golden.jsonl"))) {
    const polish = { style: item.style, tags: item.tags };
    if (item.app_category) polish.app_category = item.app_category;
    if (item.safe_to_skip !== undefined) polish.safe_to_skip = item.safe_to_skip;
    cases.push({
      id: "golden/" + item.id,
      stage: "polish",
      language: item.language || "en",
      class: item.tags[0],
      source: "golden",
      input: item.input,
      polish,
      expect: item.expect,
    });
  }
  for (const item of readJsonl(join(REPO, "perf-corpus/real-speech/spoken-punctuation-controls.jsonl"))) {
    cases.push({
      id: "controls/" + item.id,
      stage: "spoken_punctuation",
      language: item.lang,
      class: item.kind === "word" ? "mark_name_as_word" : "dictated_command",
      source: "controls",
      input: item.input,
      expected: item.expect,
    });
  }
  return cases;
}

export const toJsonl = (cases) => cases.map((item) => JSON.stringify(item)).join("\n") + "\n";

const LANGUAGE_ORDER = ["en", "de", "fr", "es", "it", "pt", "nl", "pl"];

// Rows stage / class, columns languages.
export function countTable(cases) {
  const rank = (code) => (LANGUAGE_ORDER.includes(code) ? LANGUAGE_ORDER.indexOf(code) : LANGUAGE_ORDER.length);
  const languages = [...new Set([...LANGUAGE_ORDER, ...cases.map((item) => item.language)])].toSorted((a, b) => rank(a) - rank(b) || a.localeCompare(b));
  const lines = ["| stage / class | " + languages.join(" | ") + " | total |", "|---|" + languages.map(() => "---:|").join("") + "---:|"];
  for (const [stage, classes] of Object.entries(CLASSES)) {
    for (const name of classes) {
      const row = cases.filter((item) => item.stage === stage && item.class === name);
      const cells = languages.map((code) => row.filter((item) => item.language === code).length || "·");
      lines.push("| " + stage + " / " + name + " | " + cells.join(" | ") + " | " + row.length + " |");
    }
  }
  const totals = languages.map((code) => cases.filter((item) => item.language === code).length);
  lines.push("| **total** | " + totals.map((n) => "**" + n + "**").join(" | ") + " | **" + cases.length + "** |");
  return lines.join("\n");
}

// Refuses a folder or file inside a Git worktree, following symlinks; for a
// bank folder, also the cases file and audio folder it holds. Fails closed
// unless Git says the folder is not in a repository.
export function refuseInsideGit(path, what, spawn = spawnSync) {
  const targets = [resolve(path)];
  for (const inner of ["cases.jsonl", "audio"]) if (existsSync(join(path, inner))) targets.push(join(path, inner));
  for (const target of targets) {
    let probe = target;
    // A symlink, even one whose target does not exist yet, is judged by where
    // it points: writing through it would create that file.
    for (let hops = 0; hops < 40 && lstatSync(probe, { throwIfNoEntry: false })?.isSymbolicLink(); hops++) probe = resolve(dirname(probe), readlinkSync(probe));
    while (!existsSync(probe) && dirname(probe) !== probe) probe = dirname(probe);
    probe = realpathSync(probe);
    if (!statSync(probe).isDirectory()) probe = dirname(probe);
    const env = { ...process.env, LC_ALL: "C" };
    for (const name of ["GIT_DIR", "GIT_WORK_TREE", "GIT_CEILING_DIRECTORIES"]) delete env[name];
    const git = spawn("git", ["-C", probe, "rev-parse", "--is-inside-work-tree"], { encoding: "utf8", env });
    const outside = git.status !== 0 && /not a git repository/i.test(git.stderr || "");
    if (git.error || (git.status !== 0 && !outside)) throw new BankError("Git could not check that " + what + " is outside every Git worktree");
    if (!outside && git.stdout.trim() === "true") throw new BankError(what + " must be outside every Git worktree");
  }
}

export function trainingAllowed(item) {
  const rule = SOURCES[item.source]?.training;
  return rule === "consent" ? item.consent?.training === true : rule === true;
}

// Training pairs: what the stage got and the exact text it should have given,
// only for cases whose source allows training. Engine output is a Polish input
// only where the reference differs from it in punctuation and case alone.
export function trainingPairs(cases) {
  const pair = (item, input, target) => ({ id: item.id, language: item.language, class: item.stage + "/" + item.class, input, target });
  return cases
    .filter(trainingAllowed)
    .map((item) => {
      if (item.stage === "stt") {
        const formatOnly = item.class === "punctuation_casing" && item.observed !== undefined && classifyStt(item.expected, item.observed, item.language) === "punctuation_casing";
        return formatOnly ? pair(item, item.observed, item.expected) : null;
      }
      if (item.stage === "spoken_punctuation") return pair(item, item.input, item.expected);
      if (item.stage !== "polish") return null;
      if (item.expect.unchanged === true) return pair(item, item.input, item.input);
      return typeof item.expect.exact === "string" ? pair(item, item.input, item.expect.exact) : null;
    })
    .filter(Boolean);
}

// The polish cases as a golden file for `voicetypr polish-eval --golden`.
export function goldenRows(cases) {
  return cases
    .filter((item) => item.stage === "polish")
    .map((item) => {
      const row = { id: item.id, input: item.input, style: item.polish.style };
      if (item.polish.app_category) row.app_category = item.polish.app_category;
      row.language = item.language;
      row.tags = item.polish.tags ?? [item.class];
      row.expect = item.expect;
      if (item.polish.safe_to_skip !== undefined) row.safe_to_skip = item.polish.safe_to_skip;
      return row;
    });
}

// The stt cases whose audio is on this machine, as a corpus for
// scripts/perf-harness.mjs: links to the audio, manifest.jsonl and
// corpus-meta.json. Private recordings mark the corpus evaluation-only, so
// the harness's --cleanup stage never sends them to a provider.
export function writeScoreboardCorpus(cases, { out, fleurs, bank }) {
  const manifest = new Map();
  let hasPrivate = false;
  for (const item of cases.filter((c) => c.stage === "stt")) {
    const split = item.audio.indexOf(":");
    const kind = item.audio.slice(0, split);
    const ref = item.audio.slice(split + 1);
    const from = kind === "fleurs" && fleurs ? join(fleurs, ref) : kind === "private" && bank ? join(bank, "audio", ref) : null;
    if (!from || !existsSync(from)) continue;
    const file = kind + "/" + ref;
    mkdirSync(dirname(join(out, file)), { recursive: true });
    if (!existsSync(join(out, file))) {
      try {
        symlinkSync(resolve(from), join(out, file));
      } catch (error) {
        if (error.code !== "EPERM") throw error;
        copyFileSync(from, join(out, file));
      }
    }
    hasPrivate ||= kind === "private";
    manifest.set(file, { file, lang: item.language, bucket: "edge-cases", reference: item.expected, clip_id: item.id });
  }
  writeFileSync(join(out, "manifest.jsonl"), manifest.size ? toJsonl([...manifest.values()]) : "");
  const licence = hasPrivate ? "consented recordings, evaluation-only" : "CC-BY-4.0";
  writeFileSync(join(out, "corpus-meta.json"), JSON.stringify({ type: "real", source: "voicetypr edge-case bank", licence }, null, 1) + "\n");
  return manifest.size;
}

// Adds one case from a recording on this machine to the private bank.
export function addCase({ bank, recording, language, className, expected, observed, engine, trainingConsent }, spawn = spawnSync) {
  refuseInsideGit(bank, "--bank", spawn);
  const bytes = readFileSync(recording);
  const ext = extname(recording).toLowerCase().slice(1);
  const hash = createHash("sha256").update(bytes).digest("hex");
  const item = {
    id: "private/" + hash.slice(0, 16) + "/" + engine,
    stage: "stt",
    language,
    class: className,
    source: "private",
    audio: "private:" + hash + "." + ext,
    engine,
    ...(observed !== undefined ? { observed } : {}),
    expected,
    consent: { recording: true, training: trainingConsent },
  };
  const errors = caseErrors(item);
  if (errors.length) throw new BankError(errors.join("; "));
  const casesPath = join(bank, "cases.jsonl");
  const before = existsSync(casesPath) ? readFileSync(casesPath, "utf8") : "";
  if (parseCases(before, "bank").cases.some((other) => other.id === item.id)) throw new BankError("case " + item.id + " is already in the bank");
  mkdirSync(join(bank, "audio"), { recursive: true });
  const stored = join(bank, "audio", hash + "." + ext);
  const intact = existsSync(stored) && createHash("sha256").update(readFileSync(stored)).digest("hex") === hash;
  if (!intact) {
    copyFileSync(recording, stored + ".partial");
    renameSync(stored + ".partial", stored);
  }
  writeFileSync(casesPath + ".partial", before + (before && !before.endsWith("\n") ? "\n" : "") + JSON.stringify(item) + "\n");
  renameSync(casesPath + ".partial", casesPath);
  return item.id;
}
