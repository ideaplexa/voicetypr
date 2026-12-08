import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { pathToFileURL } from "node:url";
import { validateRun } from "./run-validation.mjs";

const readRows = (file) => readFileSync(file, "utf8").trim().split("\n").map(JSON.parse);

try {
  const [scoreFile, corpus, manifestFile, baselineFile, resultFile, output] = process.argv.slice(2);
  const { scoreClip } = await import(pathToFileURL(scoreFile));
  const manifest = readRows(manifestFile);
  const results = readRows(resultFile);
  validateRun(manifest, results);
  const refs = new Map(readRows(join(corpus, "manifest.jsonl")).map((r) => [r.file, r]));
  const baselineRows = readRows(baselineFile).filter((r) =>
    r.engine === "parakeet" && r.model === "parakeet-tdt-0.6b-v3" && r.status === "OK" && r.rep === 1);
  const baseline = new Map(baselineRows.map((r) => [r.file, r]));
  if (baseline.size !== baselineRows.length || results.length !== 100) throw new Error();
  const rows = results.map((r) => {
    const entry = manifest.find((m) => m.id === r.id);
    const file = relative(corpus, entry.wav);
    const ref = refs.get(file);
    const base = baseline.get(file);
    if (!ref || !base || base.lang !== ref.lang || r.lang !== ref.lang) throw new Error();
    const a = scoreClip({ reference: ref.reference, hypothesis: r.text, lang: ref.lang });
    const b = scoreClip({ reference: ref.reference, hypothesis: base.text, lang: ref.lang });
    if (a.ref_words !== b.ref_words) throw new Error();
    return {
      runtime_id: r.id,
      clip_id: ref.clip_id,
      language: ref.lang,
      reference: ref.reference,
      ggml_hypothesis: r.text,
      coreml_hypothesis: base.text,
      ref_words: a.ref_words,
      ggml_word_errors: a.word_errors,
      coreml_word_errors: b.word_errors,
      audio_sha256: r.audio_sha256,
    };
  });
  const summary = ["all", ...new Set(rows.map((r) => r.language))].map((language) => {
    const group = rows.filter((r) => language === "all" || r.language === language);
    const sum = (key) => group.reduce((total, r) => total + r[key], 0);
    return {
      language, clips: group.length, ref_words: sum("ref_words"),
      ggml_word_errors: sum("ggml_word_errors"), coreml_word_errors: sum("coreml_word_errors"),
      ggml_wer: sum("ggml_word_errors") / sum("ref_words"),
      coreml_wer: sum("coreml_word_errors") / sum("ref_words"),
    };
  });
  mkdirSync(output);
  writeFileSync(join(output, "clips.jsonl"), rows.map(JSON.stringify).join("\n") + "\n", { flag: "wx", mode: 0o600 });
  const fields = Object.keys(rows[0]);
  const csvCell = (value) => `"${String(value).replaceAll('"', '""')}"`;
  writeFileSync(join(output, "clips.csv"),
    [fields, ...rows.map((r) => fields.map((key) => r[key]))].map((r) => r.map(csvCell).join(",")).join("\r\n") + "\r\n",
    { flag: "wx", mode: 0o600 });
  writeFileSync(join(output, "summary.json"), JSON.stringify(summary, null, 2) + "\n", { flag: "wx", mode: 0o600 });
  console.log(JSON.stringify({ status: "OK", clips: rows.length, summary }));
} catch {
  console.error("PARITY_EXPORT_FAILED");
  process.exit(1);
}
