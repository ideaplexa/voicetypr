import { readFileSync, realpathSync } from "node:fs";
import { relative } from "node:path";
import { pathToFileURL } from "node:url";
import { validateRun, validateRunPair } from "./run-validation.mjs";

const readRows = (file) => readFileSync(file, "utf8").trim().split("\n").map(JSON.parse);

try {
  const [score, corpus, manifestFile, baselineFile, resultFile, comparisonFile, mode = "decoder"] = process.argv.slice(2);
  const hasComparison = comparisonFile && comparisonFile !== "-";
  if (hasComparison && realpathSync(resultFile) === realpathSync(comparisonFile)) throw new Error();
  const { normalizeWords, scoreClip, rateWithInterval, pairedComparison } = await import(pathToFileURL(score));
  const manifest = readRows(manifestFile);
  const corpusRows = readRows(`${corpus}/manifest.jsonl`);
  const refs = new Map(corpusRows.map((r) => [r.file, r]));
  const baseline = new Map(readRows(baselineFile)
    .filter((r) => r.engine === "parakeet" && r.model === "parakeet-tdt-0.6b-v3" && r.status === "OK" && r.rep === 1)
    .map((r) => [r.file, r]));
  const results = readRows(resultFile);
  validateRun(manifest, results);
  const comparison = hasComparison ? readRows(comparisonFile) : null;
  if (comparison) validateRunPair(manifest, results, comparison, mode);
  const compare = comparison ? new Map(comparison.map((r) => [r.id, r])) : null;
  const scored = results.map((r) => {
    const entry = manifest.find((m) => m.id === r.id);
    const file = relative(corpus, entry.wav);
    const ref = refs.get(file);
    const base = baseline.get(file);
    if (!ref || !base) throw new Error();
    return {
      id: r.id,
      lang: ref.lang,
      a: scoreClip({ reference: ref.reference, hypothesis: r.text, lang: ref.lang }),
      b: scoreClip({ reference: ref.reference, hypothesis: base.text, lang: ref.lang }),
      same_normalized: JSON.stringify(normalizeWords(r.text)) === JSON.stringify(normalizeWords(base.text)),
      same_tokens: compare ? JSON.stringify(r.tokens) === JSON.stringify(compare.get(r.id)?.tokens) : null,
    };
  });
  const out = ["all", ...new Set(scored.map((r) => r.lang))].map((lang) => {
    const rows = scored.filter((r) => lang === "all" || r.lang === lang);
    return {
      lang,
      clips: rows.length,
      runtime: rateWithInterval(rows.map((r) => r.a), "word_errors", "ref_words"),
      coreml_v3: rateWithInterval(rows.map((r) => r.b), "word_errors", "ref_words"),
      paired: pairedComparison(rows, "word_errors", "ref_words"),
      normalized_identical_to_coreml: rows.filter((r) => r.same_normalized).length,
      tokens_identical_to_comparison: compare ? rows.filter((r) => r.same_tokens).length : null,
    };
  });
  console.log(JSON.stringify(out, null, 2));
} catch {
  console.error("SCORING_FAILED");
  process.exit(1);
}
