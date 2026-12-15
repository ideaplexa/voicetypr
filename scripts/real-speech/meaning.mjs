// Heuristic signs of changed meaning between a transcript and its cleanup,
// for the harness's --cleanup stage. Pure functions, no I/O. Every flag is a
// lead for a hand check, not a verdict: "four hundred" written as "400" is
// flagged although the value is the same, while a swapped role, a sign flip
// or an antonym ("approved" to "opposed") is never flagged.
import { detectLanguage, normalizeWords } from "../perf-harness/score.mjs";

export const NEGATIONS = {
  en: ["not", "never", "no", "neither", "nor", "nothing", "nobody", "none", "cannot", "dont", "doesnt", "didnt", "isnt", "arent", "wasnt", "werent", "wont", "cant", "couldnt", "shouldnt", "wouldnt"],
  de: ["nicht", "nie", "niemals", "kein", "keine", "keinen", "keinem", "keiner", "keines", "nichts", "niemand"],
  // "ne" is left out: spoken French drops it and cleanup may restore it.
  fr: ["pas", "jamais", "rien", "personne", "aucun", "aucune"],
  es: ["no", "nunca", "jamas", "nada", "nadie", "ningun", "ninguno", "ninguna"],
  it: ["non", "mai", "niente", "nulla", "nessuno", "nessuna"],
  pt: ["nao", "nunca", "jamais", "nada", "ninguem", "nenhum", "nenhuma"],
  nl: ["niet", "nooit", "geen", "niets", "niemand"],
  pl: ["nie", "nigdy", "nic", "nikt", "zaden", "zadna", "zadne"],
};

// normalizeWords decomposes accents (NFKD) without dropping the marks, so
// strip them here to match "não" and "jamás" against the plain lists.
const bare = (text) => normalizeWords(text.replace(/['’]/g, "")).map((w) => w.replace(/\p{M}/gu, ""));

const numbers = (text) => (text.match(/\d+(?:[.,]\d+)*/g) || []).map((n) => n.replace(/[.,](?=\d{3}\b)/g, "")).toSorted();

function negationCount(text, lang) {
  const list = new Set(NEGATIONS[lang] || []);
  return bare(text).filter((word) => list.has(word)).length;
}

// Reasons the output may mean something else than the input:
// - number: the digits written in the text differ (order ignored).
// - negation: the count of negation words changed.
// - language: the output's function words lean to another language and
//   outnumber the requested one's, while the input's did not.
// - content_lost: fewer than 60% of the input's words longer than three
//   letters are still in the output.
export function meaningChanges(input, output, lang) {
  const reasons = [];
  if (numbers(input).join(" ") !== numbers(output).join(" ")) reasons.push("number");
  if (NEGATIONS[lang] && negationCount(input, lang) !== negationCount(output, lang)) reasons.push("negation");
  const before = detectLanguage(input);
  const after = detectLanguage(output);
  if (
    after.lang &&
    after.lang !== lang &&
    after.scores[after.lang] > (after.scores[lang] ?? 0) &&
    !(before.lang && before.lang !== lang)
  ) {
    reasons.push(`language:${after.lang}`);
  }
  const long = (text) => new Set(bare(text).filter((w) => w.length > 3));
  const source = long(input);
  const target = long(output);
  if (source.size >= 3 && [...source].filter((w) => target.has(w)).length / source.size < 0.6) {
    reasons.push("content_lost");
  }
  return reasons;
}
