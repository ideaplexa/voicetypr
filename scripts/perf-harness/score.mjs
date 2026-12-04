// Scoring for scripts/perf-harness.mjs. Pure functions, no I/O.

// Word error rate normaliser: lowercase, Unicode NFKD, every punctuation mark
// and symbol becomes a space, split on whitespace. Digits are kept as written,
// so "3" against "three" counts as an error for every engine alike.
export function normalizeWords(text) {
  return text
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[\p{P}\p{S}]+/gu, " ")
    .split(/\s+/)
    .filter(Boolean);
}

// Case and punctuation kept: words keep their case, and every punctuation mark
// is its own token, so "Paris," against "paris" is two errors. Curly quotes,
// apostrophes and dashes are unified first, so typography alone is no error.
export function pncTokens(text) {
  const unified = text
    .normalize("NFC")
    .replace(/[\u2018\u2019\u02bc\u00b4\u0060]/g, "'")
    .replace(/[\u201c\u201d\u201e\u00ab\u00bb]/g, '"')
    .replace(/[\u2013\u2014]/g, "-")
    .replace(/\u2026/g, "...");
  return unified.match(/[\p{L}\p{M}\p{N}]+(?:['.,-][\p{L}\p{M}\p{N}]+)*|[^\s\p{L}\p{M}\p{N}]/gu) || [];
}

export function editDistance(a, b) {
  let prev = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i += 1) {
    const curr = [i];
    for (let j = 1; j <= b.length; j += 1) {
      curr[j] = Math.min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
    prev = curr;
  }
  return prev[b.length];
}

// The most frequent function words of each language the harness judges.
// Detection counts them; a language with no list is never judged.
const FUNCTION_WORDS = {
  en: "the and of to is in that it was for with are this be by on as from have they which were not has their or an at but his",
  de: "der die und das ist nicht ein eine zu den von mit sich des auf für im dem auch es werden wird sind aus bei oder nach wie einen einer wurde kann",
  fr: "le la les et des est une du que qui dans pour pas sur au il plus par sont ce avec se ou mais aux cette leur été ont",
  es: "el la los las y que en es del por con una un para se su al lo como más pero sus son fue ha este esta también muy hay entre",
  it: "il la di che e è un una per del della sono non con si gli le nel da al dei delle anche più alla come questo ha ma degli",
  pt: "o a os as de que e não do da dos das em um uma para com no na por se como ao à foi são também ser seu sua mais pelo pela ele ela isso esse essa muito nos ou",
  nl: "de het een en van is dat op te in zijn niet met voor die er aan ook als door worden wordt bij naar om dan maar kan dit hun",
  pl: "i w na się z nie do to że jest jak po od przez dla są ale co tak może oraz który która które ich jego był była było przy jako jej tym tego czy lub także już tylko ze we został została można bardzo",
};
const FUNCTION_SETS = Object.fromEntries(
  Object.entries(FUNCTION_WORDS).map(([lang, words]) => [lang, new Set(normalizeWords(words))]),
);

export function detectLanguage(text) {
  const words = normalizeWords(text);
  const scores = {};
  for (const [lang, set] of Object.entries(FUNCTION_SETS)) {
    scores[lang] = words.filter((word) => set.has(word)).length;
  }
  const [best, bestScore] = Object.entries(scores).toSorted((a, b) => b[1] - a[1])[0];
  return { lang: bestScore > 0 ? best : null, scores, words: words.length };
}

// Wrong language: another language's function words clearly outnumber the
// requested one's (by 2 or more, at least 3 hits), or the output has 5+ words
// and none of the requested language's. Short sentences in close languages
// (es/pt, fr/it) fool function-word counts, so scoreClip only asks this of an
// output that already misses half the reference. Every flag needs a hand check.
export function wrongLanguage(text, requested) {
  if (!FUNCTION_SETS[requested]) return null;
  const detected = detectLanguage(text);
  if (detected.words === 0 || !detected.lang || detected.lang === requested) return null;
  const own = detected.scores[requested];
  const top = detected.scores[detected.lang];
  if ((top >= 3 && top >= own + 2) || (own === 0 && detected.words >= 5)) return detected.lang;
  return null;
}

// Part of the output switched language: some other language gained 4 or
// more function words over the reference and now outnumbers the requested
// one's. Reference-aware, so it also sees a sentence that starts right and
// drifts, which the whole-output check misses.
export function languageSwitch(reference, hypothesis, requested) {
  if (!FUNCTION_SETS[requested]) return null;
  const ref = detectLanguage(reference).scores;
  const hyp = detectLanguage(hypothesis).scores;
  let best = null;
  for (const lang of Object.keys(hyp)) {
    if (lang === requested) continue;
    const gain = hyp[lang] - ref[lang];
    if (gain >= 4 && hyp[lang] > hyp[requested] && (!best || gain > best.gain)) best = { lang, gain };
  }
  return best ? best.lang : null;
}

const PHANTOM_PHRASES = [
  "thank you for watching",
  "thanks for watching",
  "subtitles by",
  "amara org",
  "untertitel",
  "untertitelung",
  "sous titres",
  "sous titrage",
  "subtitulos",
  "subtitulado",
  "sottotitoli",
  "legendas",
  "ondertiteling",
  "ondertiteld",
  "napisy",
  "www",
];

function trigramCounts(words) {
  const counts = new Map();
  for (let i = 0; i + 2 < words.length; i += 1) {
    const key = words.slice(i, i + 3).join(" ");
    counts.set(key, (counts.get(key) || 0) + 1);
  }
  return counts;
}

// Obvious phantom lines: a known caption-credit phrase the reference lacks, a
// three-word phrase repeated three or more times that the reference does not
// repeat, or output much longer than the reference.
export function phantomReasons(reference, hypothesis) {
  const ref = normalizeWords(reference);
  const hyp = normalizeWords(hypothesis);
  const refText = " " + ref.join(" ") + " ";
  const hypText = " " + hyp.join(" ") + " ";
  const reasons = [];
  for (const phrase of PHANTOM_PHRASES) {
    const needle = " " + normalizeWords(phrase).join(" ") + " ";
    if (hypText.includes(needle) && !refText.includes(needle)) reasons.push("phrase:" + phrase);
  }
  const refRepeats = trigramCounts(ref);
  for (const [gram, count] of trigramCounts(hyp)) {
    if (count >= 3 && (refRepeats.get(gram) || 0) < 3) {
      reasons.push("repeat:" + gram);
      break;
    }
  }
  if (hyp.length > ref.length * 1.5 + 4) reasons.push("too-long");
  return reasons;
}

export function scoreClip({ reference, hypothesis, lang }) {
  const refWords = normalizeWords(reference);
  const hypWords = normalizeWords(hypothesis);
  const refPnc = pncTokens(reference);
  const wordErrors = editDistance(refWords, hypWords);
  const wer = refWords.length === 0 ? (hypWords.length === 0 ? 0 : 1) : wordErrors / refWords.length;
  return {
    ref_words: refWords.length,
    word_errors: wordErrors,
    wer,
    ref_pnc_tokens: refPnc.length,
    pnc_errors: editDistance(refPnc, pncTokens(hypothesis)),
    empty: hypWords.length === 0,
    wrong_language:
      hypWords.length === 0
        ? null
        : (wer >= 0.5 ? wrongLanguage(hypothesis, lang) : null) ?? languageSwitch(reference, hypothesis, lang),
    phantom: hypWords.length === 0 ? [] : phantomReasons(reference, hypothesis),
  };
}

// Seeded so a rerun prints the same intervals.
export function rng(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function ratio(items, num, den) {
  let n = 0;
  let d = 0;
  for (const item of items) {
    n += item[num];
    d += item[den];
  }
  return d === 0 ? null : n / d;
}

function quantile(sorted, q) {
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.round(q * (sorted.length - 1))))];
}

function resample(items, next) {
  return Array.from({ length: items.length }, () => items[Math.floor(next() * items.length)]);
}

// Corpus-level error rate (all errors over all reference tokens) with a 95%
// percentile bootstrap interval from resampling whole clips.
export function rateWithInterval(items, num, den, { resamples = 2000, seed = 1 } = {}) {
  const value = ratio(items, num, den);
  if (value === null) return { value, low: null, high: null };
  const next = rng(seed);
  const draws = [];
  for (let r = 0; r < resamples; r += 1) draws.push(ratio(resample(items, next), num, den) ?? 0);
  draws.sort((a, b) => a - b);
  return { value, low: quantile(draws, 0.025), high: quantile(draws, 0.975) };
}

// Paired bootstrap over the same clips: how often engine A's corpus error rate
// stays below engine B's, and the 95% interval of the difference B - A.
export function pairedComparison(pairs, num, den, { resamples = 2000, seed = 1 } = {}) {
  const next = rng(seed);
  let wins = 0;
  const diffs = [];
  for (let r = 0; r < resamples; r += 1) {
    const sample = resample(pairs, next);
    const a = ratio(sample.map((p) => p.a), num, den) ?? 0;
    const b = ratio(sample.map((p) => p.b), num, den) ?? 0;
    if (a < b) wins += 1;
    diffs.push(b - a);
  }
  diffs.sort((x, y) => x - y);
  return { a_better_share: wins / resamples, diff_low: quantile(diffs, 0.025), diff_high: quantile(diffs, 0.975) };
}

// Wilson 95% interval for a share such as the wrong-language rate.
export function wilson(successes, total) {
  if (total === 0) return { value: null, low: null, high: null };
  const z = 1.959964;
  const p = successes / total;
  const denom = 1 + (z * z) / total;
  const centre = (p + (z * z) / (2 * total)) / denom;
  const half = (z * Math.sqrt((p * (1 - p)) / total + (z * z) / (4 * total * total))) / denom;
  return { value: p, low: Math.max(0, centre - half), high: Math.min(1, centre + half) };
}

// Spoken punctuation. Text becomes words (lowercase, numbers kept whole) and
// structural marks; a line break is "\n" and a blank line "\n\n". Hyphens,
// apostrophes and quotes are left out: they live inside words.
const STRUCTURAL = new Set([",", ".", ":", ";", "?", "!", "(", ")", "/"]);

export function markTokens(text) {
  const tokens = [];
  const pattern = /\n\s*\n|\n|[\p{L}\p{M}\p{N}]+(?:[.,'’-][\p{L}\p{M}\p{N}]+)*|[^\s\p{L}\p{M}\p{N}]/gu;
  for (const [token] of text.normalize("NFC").matchAll(pattern)) {
    if (token.startsWith("\n")) tokens.push(/\n\s*\n/.test(token) ? "\n\n" : "\n");
    else if (/[\p{L}\p{N}]/u.test(token)) tokens.push(token.toLowerCase());
    else if (STRUCTURAL.has(token)) tokens.push(token);
  }
  return tokens;
}

export const isMark = (token) => STRUCTURAL.has(token) || token.startsWith("\n");

// Aligns the written reference and the output by edit distance and counts the
// marks they share in place: recall = shared / marks in the reference,
// precision = shared / marks in the output.
export function markAgreement(reference, hypothesis) {
  const a = markTokens(reference);
  const b = markTokens(hypothesis);
  const cost = Array.from({ length: a.length + 1 }, (_, i) => {
    const row = new Uint32Array(b.length + 1);
    row[0] = i;
    return row;
  });
  for (let j = 1; j <= b.length; j += 1) cost[0][j] = j;
  for (let i = 1; i <= a.length; i += 1) {
    for (let j = 1; j <= b.length; j += 1) {
      cost[i][j] = Math.min(cost[i - 1][j] + 1, cost[i][j - 1] + 1, cost[i - 1][j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
  }
  let shared = 0;
  let i = a.length;
  let j = b.length;
  while (i > 0 && j > 0) {
    if (a[i - 1] === b[j - 1] && cost[i][j] === cost[i - 1][j - 1]) {
      if (isMark(a[i - 1])) shared += 1;
      i -= 1;
      j -= 1;
    } else if (cost[i][j] === cost[i - 1][j - 1] + 1) {
      i -= 1;
      j -= 1;
    } else if (cost[i][j] === cost[i - 1][j] + 1) i -= 1;
    else j -= 1;
  }
  return { shared, reference_marks: a.filter(isMark).length, output_marks: b.filter(isMark).length };
}

const COMMAND_WORDS = {
  de: ["komma", "punkt", "doppelpunkt", "semikolon", "neue zeile", "neuer absatz", "klammer auf", "klammer zu", "slash", "bindestrich"],
  fr: ["virgule", "point", "deux points", "point virgule", "à la ligne", "nouvelle ligne", "nouveau paragraphe", "ouvrez la parenthèse", "fermez la parenthèse"],
};

// Dictated command phrases that reached the output as words, matched word by
// word with the longest phrase first, so "point virgule" counts once and
// "Komma Komma" twice. Ordinary uses of a word ("point") count too, so compare
// it with the same count on the spoken reference.
export function commandWordsLeft(text, lang) {
  const words = text.toLowerCase().normalize("NFC").split(/[^\p{L}\p{M}\p{N}]+/u).filter(Boolean);
  const commands = (COMMAND_WORDS[lang] || []).map((c) => c.split(" ")).toSorted((a, b) => b.length - a.length);
  let count = 0;
  for (let i = 0; i < words.length; ) {
    const hit = commands.find((c) => c.every((word, k) => words[i + k] === word));
    if (hit) {
      count += 1;
      i += hit.length;
    } else i += 1;
  }
  return count;
}
