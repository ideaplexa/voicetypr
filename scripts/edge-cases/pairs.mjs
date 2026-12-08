// Polish training pairs from real speech (plan 084), built to the plan's mix.
// A clip is a public or consented recording, its human reference, and what
// one of our local engines wrote for it. Pure functions here; the pairs
// command in cli.mjs does the I/O. Nothing here prints text.
import { createHash } from "node:crypto";
import { NEGATIONS } from "../real-speech/meaning.mjs";
import { classifyStt } from "./bank.mjs";

// Plan 084: about 35% real speech, 25% disfluency injection, 25% identity and
// 15% hard context/dictionary/injection cases; 25-30% multilingual.
export const PLAN_MIX = { real_speech: 0.35, disfluency: 0.25, identity: 0.25, hard: 0.15 };
export const MULTILINGUAL = { min: 0.25, max: 0.3 };

// Hesitation sounds as engines write them. The app removes the English ones
// (writing/format.rs); the others are a first list for a native speaker to check.
export const FILLERS = {
  en: ["um", "uh", "erm", "hmm"],
  de: ["äh", "ähm"],
  fr: ["euh", "heu"],
  es: ["eh", "em"],
  it: ["ehm", "eh"],
  pt: ["hum", "ahn"],
  nl: ["eh", "ehm"],
  pl: ["yyy", "eee"],
};

const hash = (text) => parseInt(createHash("sha256").update(text).digest("hex").slice(0, 8), 16);
const SENTENCE_END = /[.!?…]/;

// Words with their case, and which word ends a sentence, from the marks
// between words. Hyphens and apostrophes split words, so "real-life" and
// "real life" are the same words.
function layout(text) {
  const words = [];
  const ends = new Map();
  const re = /[\p{L}\p{M}\p{N}]+/gu;
  let match;
  let last = 0;
  while ((match = re.exec(text))) {
    const mark = text.slice(last, match.index).match(SENTENCE_END)?.[0];
    if (words.length && mark) ends.set(words.length - 1, mark);
    words.push(match[0]);
    last = match.index + match[0].length;
  }
  const tail = text.slice(last).match(SENTENCE_END)?.[0] ?? "";
  return { words, ends, tail };
}

const upper = (word) => /^\p{Lu}/u.test(word);

// Why the engine's text is worse than the reference when both hold the same
// words: no final mark or the wrong one, two sentences run together, or a
// sentence or a name not capitalised. Commas and an extra capital ("the Sun")
// are style, so they never count; an empty list means the engine's text is as
// good. Numbers written differently ("1.000" and "1,000") are not the same
// words, so that clip goes to a person (null).
const writtenNumbers = (text) => (text.match(/[-−]?\d(?:[\d.,]*\d)?/g) || []).join(" ");
export function measurablyWorse(engine, reference) {
  const e = layout(engine.normalize("NFC"));
  const r = layout(reference.normalize("NFC"));
  if (e.words.length !== r.words.length || e.words.some((w, i) => w.toLowerCase() !== r.words[i].toLowerCase())) return null;
  if (writtenNumbers(engine) !== writtenNumbers(reference)) return null;
  const reasons = new Set();
  if (r.tail && !e.tail) reasons.add("final_punctuation");
  else if (r.tail && e.tail !== r.tail && (r.tail === "?" || e.tail === "?" || r.tail === "!" || e.tail === "!")) reasons.add("final_mark");
  const strong = (mark) => mark === "?" || mark === "!";
  for (const [i, mark] of r.ends) {
    if (i === r.words.length - 1) continue;
    if (!e.ends.has(i)) reasons.add("run_on");
    else if (e.ends.get(i) !== mark && (strong(mark) || strong(e.ends.get(i)))) reasons.add("final_mark");
  }
  r.words.forEach((word, i) => {
    if (upper(word) && !upper(e.words[i])) reasons.add(i === 0 || r.ends.has(i - 1) ? "sentence_case" : "name_case");
  });
  return [...reasons].sort();
}

// One hesitation and one repeated word, placed by a hash of the key so a
// rerun builds the same pairs. A negation is never the repeated word: "not
// not" can be meant, so removing one would teach a change of meaning.
export function injectDisfluency(text, language, key) {
  const fillers = FILLERS[language];
  if (!fillers) return null;
  const tokens = text.split(" ");
  let seed = hash(key);
  const pick = (n) => {
    const value = seed % n;
    seed = Math.floor(seed / n) || hash(key + n);
    return value;
  };
  const filler = fillers[pick(fillers.length)];
  const at = 1 + pick(Math.max(1, tokens.length - 1));
  const out = [...tokens.slice(0, at), filler + ",", ...tokens.slice(at)];
  const j = pick(out.length);
  const word = out[j].replace(/[^\p{L}\p{N}'’-]+$/u, "");
  const negations = new Set(NEGATIONS[language] || []);
  const bare = word.toLowerCase().normalize("NFKD").replace(/\p{M}/gu, "").replace(/['’]/g, "");
  if (word && /^\p{L}/u.test(word) && !fillers.includes(word.toLowerCase()) && !negations.has(bare)) out.splice(j, 0, word);
  return out.join(" ");
}

// Every candidate pair a clip gives, before the guard and the mix. Clips whose
// words differ from the reference go to the queue for a person: only they can
// say which fix the text itself supports.
export function candidatePairs(clips) {
  const pairs = [];
  const queue = [];
  const sentences = new Set();
  for (const clip of clips) {
    // Split by the sentence's own words, so the same sentence under two ids
    // or from two corpora never lands in both train and dev.
    const sentence = clip.reference.normalize("NFC").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
    const base = { language: clip.lang, sentence: clip.sentence_id, split: hash("split:" + sentence) % 10 === 0 ? "dev" : "train", source: clip.source };
    const engine = clip.text.trim();
    const reference = clip.reference.trim();
    const worse = engine === reference ? [] : classifyStt(reference, engine, clip.lang) === "punctuation_casing" ? measurablyWorse(engine, reference) : null;
    if (worse === null) {
      queue.push({ ...base, file: clip.file, ...(clip.audio_path ? { audio_path: clip.audio_path } : {}), class: classifyStt(reference, engine, clip.lang), input: engine, reference });
    } else {
      const target = worse.length ? reference : engine;
      pairs.push({ ...base, file: clip.file, slice: "real_speech", class: worse.length ? "fix:" + worse.join("+") : "keep", input: engine, target });
      const stumbled = injectDisfluency(engine, clip.lang, clip.file);
      if (stumbled) pairs.push({ ...base, file: clip.file, slice: "disfluency", class: "filler+repeat", input: stumbled, target });
    }
    const sentenceKey = clip.lang + ":" + sentence;
    if (!sentences.has(sentenceKey)) {
      sentences.add(sentenceKey);
      pairs.push({ ...base, slice: "identity", class: "clean_text", input: reference, target: reference });
    }
  }
  return { pairs, queue };
}

// The largest set at the plan's mix the pools allow, with the multilingual
// share in range. Slices with no pool (hard cases today) stay empty and are
// reported, and the others keep their planned proportions to each other.
export function buildMix(pairs, { mix = PLAN_MIX, multilingual = (MULTILINGUAL.min + MULTILINGUAL.max) / 2, total = Infinity } = {}) {
  const pools = {};
  for (const slice of Object.keys(mix)) pools[slice] = { en: [], other: [] };
  for (const pair of pairs) pools[pair.slice]?.[pair.language === "en" ? "en" : "other"].push(pair);
  const fillable = Object.keys(mix).filter((slice) => pools[slice].en.length + pools[slice].other.length > 0);
  const share = fillable.reduce((sum, slice) => sum + mix[slice], 0);
  let n = total;
  for (const slice of fillable) {
    const p = mix[slice] / share;
    n = Math.min(n, pools[slice].en.length / (p * (1 - multilingual)), pools[slice].other.length / (p * multilingual));
  }
  n = Math.floor(n);
  const order = (list) => list.toSorted((a, b) => hash(a.slice + a.input + a.language) - hash(b.slice + b.input + b.language));
  const spread = (list, count) => {
    const byLanguage = new Map();
    for (const pair of order(list)) byLanguage.set(pair.language, [...(byLanguage.get(pair.language) || []), pair]);
    const taken = [];
    const queues = [...byLanguage.values()];
    for (let i = 0; taken.length < count && queues.some((q) => q.length); i++) {
      const q = queues[i % queues.length];
      if (q.length) taken.push(q.shift());
    }
    return taken;
  };
  const chosen = [];
  for (const slice of fillable) {
    const want = Math.floor((n * mix[slice]) / share);
    const other = Math.min(pools[slice].other.length, Math.max(0, Math.round(want * multilingual)));
    chosen.push(...order(pools[slice].en).slice(0, want - other), ...spread(pools[slice].other, other));
  }
  const unfilled = Object.keys(mix).filter((slice) => !fillable.includes(slice));
  return { pairs: chosen, unfilled, plannedTotal: Math.round(chosen.length / share) };
}

export function mixReport(pairs) {
  const count = (key) => pairs.reduce((acc, pair) => ({ ...acc, [key(pair)]: (acc[key(pair)] || 0) + 1 }), {});
  return {
    total: pairs.length,
    by_slice: count((p) => p.slice),
    by_language: count((p) => p.language),
    by_slice_language: count((p) => p.slice + "|" + p.language),
    by_class: count((p) => p.slice + "|" + p.class.split(":")[0]),
    multilingual: pairs.length ? Math.round((1000 * pairs.filter((p) => p.language !== "en").length) / pairs.length) / 1000 : 0,
  };
}
