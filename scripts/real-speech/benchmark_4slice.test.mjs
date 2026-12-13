import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  EU8_LANGUAGES,
  assertOutsideGitWorktree,
  assertRealSpeechMetadata,
  assertRealSpeechPath,
  buildGateVerdicts,
  buildScoreboard,
  latencyGateClass,
  loadPackCatalog,
  pairedWerDelta,
  percentile,
  readJsonOrJsonlRows,
  renderMarkdown,
  scoreAccuracy,
  scoreDomainSlice,
  scoreFleursSlice,
  scoreLatencySlice,
  scoreSpontaneousSlice,
  termRecall,
} from "./benchmark_4slice.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(HERE, "../..");
const SCRIPT = join(HERE, "benchmark_4slice.mjs");
const PACKS_RS = join(REPO, "src-tauri/crates/transcript-text/src/packs.rs");

const tempDir = () => mkdtempSync(join(tmpdir(), "voicetypr-4slice-"));
const jsonl = (rows) => rows.map((row) => JSON.stringify(row)).join("\n") + "\n";
const writeJsonl = (path, rows) => writeFileSync(path, jsonl(rows));
const closeTo = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-9, `${actual} != ${expected}`);

test("WER/CER normalization strips case and punctuation but keeps diacritics, umlauts and ß significant", () => {
  const clean = scoreAccuracy({ reference: "Große Straße, café!", hypothesis: "große straße café" });
  assert.equal(clean.wer, 0);
  assert.equal(clean.cer, 0);

  const punctuation = scoreAccuracy({ reference: "Hallo, Welt!", hypothesis: "hallo welt" });
  assert.equal(punctuation.wer, 0);
  assert.equal(punctuation.cer, 0);

  const transliterated = scoreAccuracy({ reference: "Große Straße", hypothesis: "grosse strasse" });
  assert.ok(transliterated.wer > 0);
  assert.ok(transliterated.cer > 0);

  const accents = scoreAccuracy({ reference: "café naïve", hypothesis: "cafe naive" });
  assert.ok(accents.wer > 0);
  assert.ok(accents.cer > 0);

  const wrong = scoreAccuracy({ reference: "one two three", hypothesis: "one four three" });
  closeTo(wrong.wer, 1 / 3);
  assert.ok(wrong.cer > 0);
});

test("paired bootstrap reports candidate-minus-baseline ΔWER and a constant 95% upper bound", () => {
  const pair = { a: { word_errors: 2, ref_words: 10 }, b: { word_errors: 1, ref_words: 10 } };
  const worse = pairedWerDelta([pair], { resamples: 100, seed: 7 });
  closeTo(worse.delta_pp, 10);
  closeTo(worse.ci95_upper_pp, 10);

  const better = pairedWerDelta([{ a: pair.b, b: pair.a }], { resamples: 100, seed: 7 });
  closeTo(better.delta_pp, -10);
  closeTo(better.ci95_upper_pp, -10);
});

test("synthetic paths and synthetic/TTS manifest metadata are hard-rejected", () => {
  assert.throws(() => assertRealSpeechPath("/tmp/perf-corpus/synthetic/fleurs", "corpus"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechPath("C:\\data\\perf-corpus\\synthetic\\fleurs", "corpus"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechPath("/tmp/recordings/tts/de-1.wav", "corpus"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechPath("/tmp/text-to-speech/de-1.wav", "corpus"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechMetadata({ file: "de/1.wav", synthetic: true }, "manifest row"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechMetadata({ file: "de/1.wav", tts: true }, "manifest row"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechMetadata({ file: "de/1.wav", synthetic: 1 }, "manifest row"), /synthetic\/TTS/);
  assert.doesNotThrow(() => assertRealSpeechMetadata({ file: "de/1.wav", synthetic: false, tts: "false" }, "manifest row"));
  assert.throws(() => assertRealSpeechMetadata({ file: "de/1.wav", type: "tts" }, "manifest row"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechMetadata({ file: "de/1.wav", source: "tts" }, "manifest row"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechMetadata({ file: "recordings/synthetic/de-1.wav" }, "manifest row"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechMetadata({ file: "de/1.wav", provenance: { tts: true } }, "manifest row"), /synthetic\/TTS/);
  assert.throws(() => assertRealSpeechMetadata({ file: "de/1.wav", nested: [{ audio_path: "clips/tts/de-1.wav" }] }, "manifest row"), /synthetic\/TTS/);
  assert.doesNotThrow(() => assertRealSpeechMetadata({ file: "recordings/real/de-1.wav", source: "microphone" }, "manifest row"));

  const wrapped = join(tempDir(), "manifest.json");
  writeFileSync(wrapped, JSON.stringify({ source: "tts", rows: [{ file: "de/1.wav", lang: "de", reference: "Hallo." }] }));
  assert.throws(() => readJsonOrJsonlRows(wrapped, "test manifest"), /synthetic\/TTS/);
});

test("the output guard refuses a Git worktree and fails closed when Git cannot decide", () => {
  const inGit = () => ({ status: 0, stdout: "true\n", stderr: "" });
  assert.throws(() => assertOutsideGitWorktree(join(tmpdir(), "bench-out"), inGit), /outside every Git worktree/);
  const uncertain = () => ({ status: 1, stdout: "", stderr: "fatal: detected dubious ownership" });
  assert.throws(() => assertOutsideGitWorktree(join(tmpdir(), "bench-out"), uncertain), /Git could not check/);
  const outside = () => ({ status: 128, stdout: "", stderr: "fatal: not a git repository (or any of the parent directories): .git" });
  assert.doesNotThrow(() => assertOutsideGitWorktree(join(tmpdir(), "bench-out"), outside));
  const ambiguous = () => ({ status: 0, stdout: "", stderr: "" });
  assert.throws(() => assertOutsideGitWorktree(join(tmpdir(), "bench-out"), ambiguous), /Git could not check/);
  const bare = () => ({ status: 0, stdout: "false\n", stderr: "" });
  assert.doesNotThrow(() => assertOutsideGitWorktree(join(tmpdir(), "bench-out"), bare));
});

test("the Rust dictionary pack catalog is extracted from packs.rs", () => {
  const catalog = loadPackCatalog(PACKS_RS);
  assert.deepEqual(Object.keys(catalog).toSorted(), ["finance", "legal-de", "legal-en", "medical-en-de", "software-dev"]);
  assert.ok(catalog["legal-de"].terms.includes("ABGB"));
  assert.ok(catalog["legal-de"].terms.includes("Grundbuch"));
  assert.ok(catalog["software-dev"].terms.includes("kubectl"));
  assert.ok(catalog.finance.terms.includes("EBITDA"));
  assert.ok(catalog["medical-en-de"].terms.includes("Anamnese"));
  assert.throws(() => scoreDomainSlice({ runs: [], manifest: [], packs: ["unknown-pack"], catalog }), /unknown dictionary pack id/);
});

test("domain term recall handles exact and multi-word normalized terms", () => {
  const terms = ["ABGB", "einstweilige Verfügung"];
  assert.equal(termRecall("Die einstweilige Verfügung und der ABGB.", "die einstweilige verfügung und der abgb", terms).accuracy, 1);
  assert.equal(termRecall("Die einstweilige Verfügung und der ABGB.", "Die Verfügung und der Paragraph.", terms).accuracy, 0);

  const sharp = termRecall("We use C# and C++ here.", "we use c# and c++ here", ["C#", "C++"]);
  assert.equal(sharp.accuracy, 1);
  assert.equal(termRecall("We use C# here.", "we use c++ here", ["C#"]).accuracy, 0);
  assert.equal(termRecall("We use C++ here.", "we use c# here", ["C++"]).accuracy, 0);
});

const domainCatalog = {
  "legal-de": { id: "legal-de", name: "Legal test", description: "", languages: ["de"], terms: ["ABGB", "Grundbuch"] },
};

function domainRows(absentTreatmentText) {
  return [
    { engine: "whisper", model: "large-v3", file: "target.wav", rep: 1, lang: "de", status: "OK", text: "Wir lesen den Paragraph heute." },
    { engine: "whisper", model: "large-v3", file: "absent.wav", rep: 1, lang: "de", status: "OK", text: "Dies ist ein einfacher und ruhiger Satz ohne Fachbegriffe." },
    { engine: "whisper", model: "large-v3", file: "target.wav", rep: 1, lang: "de", status: "OK", text: "Wir lesen den ABGB heute.", packs: ["legal-de"] },
    { engine: "whisper", model: "large-v3", file: "absent.wav", rep: 1, lang: "de", status: "OK", text: absentTreatmentText, packs: ["legal-de"] },
  ];
}

const domainManifest = [
  { file: "target.wav", lang: "de", reference: "Wir lesen den ABGB heute." },
  { file: "absent.wav", lang: "de", reference: "Dies ist ein einfacher und ruhiger Satz ohne Fachbegriffe." },
];

test("slice 3 reports target-term error reduction and passes absent-term harm at or under 0.15 pp", () => {
  const slice = scoreDomainSlice({
    runs: domainRows("Dies ist ein einfacher und ruhiger Satz ohne Fachbegriffe."),
    manifest: domainManifest,
    packs: ["legal-de"],
    catalog: domainCatalog,
  });
  assert.equal(slice.rows.length, 1);
  const row = slice.rows[0];
  assert.equal(row.target.matched_units, 1);
  assert.equal(row.target.term_occurrences, 1);
  assert.equal(row.target.baseline_accuracy, 0);
  assert.equal(row.target.pack_accuracy, 1);
  closeTo(row.target.error_reduction_pp, 100);
  assert.equal(row.absent.matched_units, 1);
  closeTo(row.absent.harm_pp, 0);
  assert.equal(row.harm_gate, "PASS");
  assert.equal(buildGateVerdicts({ fleurs: null, spontaneous: null, domain: slice, latency: null }).slice3_absent_term_harm.verdict, "PASS");
});


test("slice 3 scores language-specific packs only where packs.rs applies them", () => {
  const manifest = [
    ...domainManifest,
    { file: "english.wav", lang: "en", reference: "This is a plain English sentence." },
  ];
  const runs = [
    ...domainRows("Dies ist ein einfacher und ruhiger Satz ohne Fachbegriffe."),
    { engine: "whisper", model: "large-v3", file: "english.wav", rep: 1, lang: "en", status: "OK", text: "This is a plain English sentence." },
    { engine: "whisper", model: "large-v3", file: "english.wav", rep: 1, lang: "en", status: "OK", text: "", packs: ["legal-de"] },
  ];
  const slice = scoreDomainSlice({ runs, manifest, packs: ["legal-de"], catalog: domainCatalog });
  assert.equal(slice.rows[0].eligible_utterances, 2);
  assert.equal(slice.rows[0].absent.matched_units, 1);
  closeTo(slice.rows[0].absent.harm_pp, 0);
});

test("slice 3 fails the VOIC-47 gate when absent-term harm is over 0.15 pp", () => {
  const slice = scoreDomainSlice({ runs: domainRows(""), manifest: domainManifest, packs: ["legal-de"], catalog: domainCatalog });
  const row = slice.rows[0];
  assert.ok(row.absent.harm_pp > 0.15);
  assert.equal(row.harm_gate, "FAIL");
  assert.equal(buildGateVerdicts({ fleurs: null, spontaneous: null, domain: slice, latency: null }).slice3_absent_term_harm.verdict, "FAIL");
});

test("slice 2 groups WER/CER by engine, language and accent while preserving style labels", () => {
  const manifest = [
    { file: "de-at/1.wav", lang: "de", reference: "Das ist ein Test.", accent: "austrian", style: "spontaneous" },
    { file: "en-in/1.wav", lang: "en", reference: "This is a test.", accent: "indian", style: "fast" },
  ];
  const runs = [
    { engine: "whisper", model: "large-v3", file: "de-at/1.wav", rep: 1, lang: "de", status: "OK", text: "Das ist ein Test." },
    { engine: "whisper", model: "large-v3", file: "en-in/1.wav", rep: 1, lang: "en", status: "OK", text: "This is test." },
  ];
  const slice = scoreSpontaneousSlice({ runs, manifest });
  assert.equal(slice.rows.length, 2);
  const german = slice.rows.find((row) => row.lang === "de");
  assert.equal(german.accent, "austrian");
  assert.deepEqual(german.styles, ["spontaneous"]);
  assert.equal(german.wer, 0);
  const english = slice.rows.find((row) => row.lang === "en");
  assert.equal(english.accent, "indian");
  closeTo(english.wer, 1 / 4);
  assert.ok(english.cer > 0);
});

test("slice 1 paired comparison is complete only when every EU8 language is matched", () => {
  const manifest = EU8_LANGUAGES.map((lang) => ({ file: `${lang}/1.wav`, lang, reference: "Hello world." }));
  const runs = EU8_LANGUAGES.flatMap((lang) => [
    { engine: "base", model: "m", file: `${lang}/1.wav`, rep: 1, lang, status: "OK", text: "Hello world." },
    { engine: "candidate", model: "m", file: `${lang}/1.wav`, rep: 1, lang, status: "OK", text: "Hello world." },
  ]);
  const slice = scoreFleursSlice({ runs, manifest, baseline: "base:m", resamples: 100 });
  assert.equal(slice.rows.length, 16);
  assert.equal(slice.macro.find((row) => row.pair === "candidate:m").wer, 0);
  assert.equal(slice.comparisons.length, 1);
  assert.equal(slice.comparisons[0].complete_eu8, true);
  assert.equal(slice.comparisons[0].macro.ci95_upper_pp, 0);
  assert.equal(buildGateVerdicts({ fleurs: slice, spontaneous: null, domain: null, latency: null }).slice1_fleurs_paired_dwer.verdict, "PASS");

  const incomplete = scoreFleursSlice({ runs: runs.filter((row) => row.lang !== "pl"), manifest: manifest.filter((row) => row.lang !== "pl"), baseline: "base:m", resamples: 100 });
  assert.equal(incomplete.comparisons[0].complete_eu8, false);
  assert.equal(buildGateVerdicts({ fleurs: incomplete, spontaneous: null, domain: null, latency: null }).slice1_fleurs_paired_dwer.verdict, "NOT-RUN");

  const partialManifest = [
    { file: "en/1.wav", lang: "en", reference: "Hello world." },
    { file: "en/2.wav", lang: "en", reference: "Hello again." },
    ...manifest.filter((row) => row.lang !== "en"),
  ];
  const partialRuns = runs.filter((row) => row.file !== "en/2.wav");
  const partial = scoreFleursSlice({ runs: partialRuns, manifest: partialManifest, baseline: "base:m", resamples: 100 });
  assert.equal(partial.comparisons[0].complete_eu8, false);
  assert.equal(partial.comparisons[0].by_language.find((row) => row.lang === "en").missing_clips, 1);
  assert.equal(buildGateVerdicts({ fleurs: partial, spontaneous: null, domain: null, latency: null }).slice1_fleurs_paired_dwer.verdict, "NOT-RUN");
});

function latencyRow(overrides = {}) {
  return {
    platform: "macos",
    engine: "parakeet",
    model: "parakeet-tdt-0.6b-v3",
    audio_sec: 5,
    stop_to_text_ms: 100,
    text_to_landing_ms: 10,
    landing_to_posted_ms: 15,
    stop_to_posted_ms: 130,
    peak_rss_mb: 1800,
    delivery_outcome: "pasted",
    ...overrides,
  };
}

test("slice 4 classifies darwin as macOS, not Windows", () => {
  assert.equal(latencyGateClass({ platform: "darwin", model: "parakeet-v3" }), "mac-fast");
  assert.equal(latencyGateClass({ platform: "darwin", model: "large-v3" }), "mac-2b");
  assert.equal(latencyGateClass({ platform: "win32", model: "small" }), "windows-cpu");
  assert.equal(latencyGateClass({ platform: "win32-cpu", model: "small" }), "windows-cpu");
  assert.equal(latencyGateClass({ platform: "machine-windows", model: "small" }), "windows-cpu");
});

test("slice 4 computes p50/p95/p99 per platform, engine and model and passes clean latency rows", () => {
  assert.equal(percentile([10, 20, 30, 40], 50), 20);
  assert.equal(percentile([10, 20, 30, 40], 95), 40);
  assert.equal(percentile([10, 20, 30, 40], 99), 40);

  const rows = [
    latencyRow(),
    latencyRow({ platform: "macos", engine: "whisper", model: "large-v3", stop_to_text_ms: 400, stop_to_posted_ms: 450, peak_rss_mb: 2200 }),
    latencyRow({ platform: "windows", engine: "whisper", model: "medium", stop_to_text_ms: 290, stop_to_posted_ms: 340, peak_rss_mb: 2300 }),
  ];
  const slice = scoreLatencySlice({ rows });
  assert.equal(slice.rows, 3);
  assert.equal(slice.clean_posted_rows, 3);
  assert.equal(slice.anomalies.length, 0);
  const fast = slice.groups.find((row) => row.gate_class === "mac-fast");
  assert.equal(fast.metrics.stop_to_posted_ms.p50, 130);
  assert.equal(fast.metrics.stop_to_posted_ms.p95, 130);
  assert.equal(fast.metrics.stop_to_posted_ms.p99, 130);
  assert.equal(fast.gate_5s.verdict, "PASS");
  const gates = buildGateVerdicts({ fleurs: null, spontaneous: null, domain: null, latency: slice });
  assert.equal(gates.slice4_mac_fast_5s.verdict, "PASS");
  assert.equal(gates.slice4_mac_2b_5s.verdict, "PASS");
  assert.equal(gates.slice4_windows_cpu_5s.verdict, "PASS");
  assert.equal(gates.slice4_peak_rss.verdict, "PASS");
  assert.equal(gates.slice4_silent_partial_deliveries.verdict, "PASS");
});

test("slice 4 fails over-budget latency/RSS and counts non-pasted or dropped-text rows as anomalies", () => {
  const rows = [
    latencyRow({ stop_to_posted_ms: 400, peak_rss_mb: 2700 }),
    latencyRow({ delivery_outcome: "held", stop_to_posted_ms: null, text_to_landing_ms: null, landing_to_posted_ms: null }),
    latencyRow({ dropped_text: true }),
  ];
  const slice = scoreLatencySlice({ rows });
  assert.equal(slice.anomalies.length, 2);
  assert.equal(slice.clean_posted_rows, 1);
  const gates = buildGateVerdicts({ fleurs: null, spontaneous: null, domain: null, latency: slice });
  assert.equal(gates.slice4_mac_fast_5s.verdict, "FAIL");
  assert.equal(gates.slice4_peak_rss.verdict, "FAIL");
  assert.equal(gates.slice4_silent_partial_deliveries.verdict, "FAIL");
});

test("omitted slices and gates are explicit NOT-RUN, never fabricated", () => {
  const slices = { fleurs: null, spontaneous: null, domain: null, latency: null };
  const gates = buildGateVerdicts(slices);
  for (const [name, gate] of Object.entries(gates)) {
    assert.equal(gate.verdict, "NOT-RUN", name);
  }
  const scoreboard = buildScoreboard({ inputs: { out: "/tmp/out" }, slices });
  const markdown = renderMarkdown(scoreboard);
  assert.match(markdown, /`NOT-RUN`/);
  assert.match(markdown, /--fleurs-runs/);
  assert.match(markdown, /--latency-runs/);
});

function writeCliFixtures(dir) {
  const corpus = join(dir, "fleurs-corpus");
  mkdirSync(corpus, { recursive: true });
  writeFileSync(join(corpus, "corpus-meta.json"), JSON.stringify({ type: "real", source: "test microphone corpus" }));
  writeJsonl(
    join(corpus, "manifest.jsonl"),
    EU8_LANGUAGES.map((lang) => ({ file: `${lang}/1.wav`, lang, reference: "Hello world.", bucket: "5s" })),
  );
  writeJsonl(
    join(dir, "fleurs-runs.jsonl"),
    EU8_LANGUAGES.flatMap((lang) => [
      { engine: "base", model: "m", file: `${lang}/1.wav`, rep: 1, lang, status: "OK", text: "Hello world." },
      { engine: "candidate", model: "m", file: `${lang}/1.wav`, rep: 1, lang, status: "OK", text: "Hello world." },
    ]),
  );

  writeFileSync(
    join(dir, "spontaneous-manifest.json"),
    JSON.stringify([{ file: "de-at/1.wav", lang: "de", reference: "Das ist ein Test.", accent: "austrian", style: "spontaneous" }]),
  );
  writeJsonl(join(dir, "spontaneous-runs.jsonl"), [
    { engine: "whisper", model: "large-v3", file: "de-at/1.wav", rep: 1, lang: "de", status: "OK", text: "Das ist ein Test." },
  ]);

  writeJsonl(join(dir, "domain-manifest.jsonl"), domainManifest);
  writeJsonl(join(dir, "domain-runs.jsonl"), domainRows("Dies ist ein einfacher und ruhiger Satz ohne Fachbegriffe."));
  writeFileSync(join(dir, "spoken.json"), JSON.stringify([{ engine: "whisper:large-v3", lang: "de", mode: "on", recordings: 1, recall: 1, precision: 1, commands_left: 0, spoken_commands: 1, wer: 0 }]));

  writeJsonl(join(dir, "latency-runs.jsonl"), [
    latencyRow(),
    latencyRow({ platform: "macos", engine: "whisper", model: "large-v3", stop_to_text_ms: 400, stop_to_posted_ms: 450, peak_rss_mb: 2200 }),
    latencyRow({ platform: "windows", engine: "whisper", model: "medium", stop_to_text_ms: 290, stop_to_posted_ms: 340, peak_rss_mb: 2300 }),
  ]);
}

test("end-to-end CLI smoke writes schema-versioned JSON and Markdown outside Git", () => {
  const dir = tempDir();
  writeCliFixtures(dir);
  const out = join(dir, "out");
  const result = spawnSync(
    process.execPath,
    [
      SCRIPT,
      "--out",
      out,
      "--fleurs-runs",
      join(dir, "fleurs-runs.jsonl"),
      "--fleurs-corpus",
      join(dir, "fleurs-corpus"),
      "--baseline",
      "base:m",
      "--spontaneous-runs",
      join(dir, "spontaneous-runs.jsonl"),
      "--spontaneous-manifest",
      join(dir, "spontaneous-manifest.json"),
      "--domain-runs",
      join(dir, "domain-runs.jsonl"),
      "--domain-manifest",
      join(dir, "domain-manifest.jsonl"),
      "--packs",
      "legal-de",
      "--spoken-punct-json",
      join(dir, "spoken.json"),
      "--latency-runs",
      join(dir, "latency-runs.jsonl"),
    ],
    { encoding: "utf8" },
  );
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, "");
  assert.ok(existsSync(join(out, "scoreboard.json")));
  assert.ok(existsSync(join(out, "scoreboard.md")));
  const scoreboard = JSON.parse(readFileSync(join(out, "scoreboard.json"), "utf8"));
  assert.equal(scoreboard.schema_version, 1);
  assert.equal(scoreboard.gate_verdicts.slice1_fleurs_paired_dwer.verdict, "PASS");
  assert.equal(scoreboard.gate_verdicts.slice3_absent_term_harm.verdict, "PASS");
  assert.equal(scoreboard.gate_verdicts.slice4_mac_fast_5s.verdict, "PASS");
  assert.equal(scoreboard.gate_verdicts.slice4_mac_2b_5s.verdict, "PASS");
  assert.equal(scoreboard.gate_verdicts.slice4_windows_cpu_5s.verdict, "PASS");
  assert.equal(scoreboard.gate_verdicts.slice4_peak_rss.verdict, "PASS");
  assert.equal(scoreboard.gate_verdicts.slice4_silent_partial_deliveries.verdict, "PASS");
  assert.equal(scoreboard.gate_verdicts.overall.verdict, "PASS");
  assert.equal(scoreboard.slices.spontaneous.rows[0].accent, "austrian");
  assert.equal(scoreboard.slices.domain.spoken_punctuation.length, 1);
  const markdown = readFileSync(join(out, "scoreboard.md"), "utf8");
  assert.match(markdown, /# Unified real-speech benchmark scoreboard/);
  assert.match(markdown, /`PASS`/);
  assert.match(markdown, /candidate:m vs base:m/);
  assert.match(markdown, /austrian/);
  assert.doesNotMatch(markdown + JSON.stringify(scoreboard), /Hello world|Wir lesen den ABGB/);
});

test("CLI smoke with omitted slices writes explicit NOT-RUN markers", () => {
  const dir = tempDir();
  const out = join(dir, "out");
  const result = spawnSync(process.execPath, [SCRIPT, "--out", out], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  const scoreboard = JSON.parse(readFileSync(join(out, "scoreboard.json"), "utf8"));
  assert.equal(scoreboard.gate_verdicts.overall.verdict, "NOT-RUN");
  assert.equal(scoreboard.slices.fleurs.status, "NOT-RUN");
  assert.match(scoreboard.slices.fleurs.reason, /--fleurs-runs/);
  const markdown = readFileSync(join(out, "scoreboard.md"), "utf8");
  assert.match(markdown, /`NOT-RUN`/);
  assert.match(markdown, /--spontaneous-runs/);
  assert.match(markdown, /--domain-runs/);
});

test("CLI refuses slice modifier flags without their slice inputs", () => {
  const dir = tempDir();
  const baselineOnly = spawnSync(process.execPath, [SCRIPT, "--out", join(dir, "out"), "--baseline", "base:m"], { encoding: "utf8" });
  assert.notEqual(baselineOnly.status, 0);
  assert.match(baselineOnly.stderr, /--baseline needs --fleurs-runs/);

  const packsOnly = spawnSync(process.execPath, [SCRIPT, "--out", join(dir, "out"), "--packs", "legal-de"], { encoding: "utf8" });
  assert.notEqual(packsOnly.status, 0);
  assert.match(packsOnly.stderr, /--packs\/--packs-rs need --domain-runs/);
});

test("CLI refuses --out inside a Git worktree with a non-zero exit", () => {
  const result = spawnSync(process.execPath, [SCRIPT, "--out", REPO], { encoding: "utf8" });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /--out must be outside every Git worktree/);
});

test("CLI refuses a synthetic corpus path and synthetic manifest entries with a non-zero exit", () => {
  const dir = tempDir();
  const runs = join(dir, "runs.jsonl");
  writeJsonl(runs, []);
  const syntheticCorpus = join(dir, "perf-corpus-synthetic");
  mkdirSync(syntheticCorpus, { recursive: true });
  const badPath = spawnSync(process.execPath, [SCRIPT, "--out", join(dir, "out"), "--fleurs-runs", runs, "--fleurs-corpus", syntheticCorpus], { encoding: "utf8" });
  assert.notEqual(badPath.status, 0);
  assert.match(badPath.stderr, /synthetic\/TTS audio may never be used/);

  const corpus = join(dir, "corpus");
  mkdirSync(corpus, { recursive: true });
  writeJsonl(join(corpus, "manifest.jsonl"), [{ file: "en/1.wav", lang: "en", reference: "Hello.", synthetic: true }]);
  const badRow = spawnSync(process.execPath, [SCRIPT, "--out", join(dir, "out2"), "--fleurs-runs", runs, "--fleurs-corpus", corpus], { encoding: "utf8" });
  assert.notEqual(badRow.status, 0);
  assert.match(badRow.stderr, /synthetic\/TTS audio may never be used/);
});
