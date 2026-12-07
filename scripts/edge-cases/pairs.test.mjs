import { expect, test } from "vitest";
import { buildMix, candidatePairs, injectDisfluency, measurablyWorse } from "./pairs.mjs";

test("a real-speech pair is kept only where the engine's text is measurably worse", () => {
  expect(measurablyWorse("Secondo la polizia il corpo era lì.", "Secondo la polizia, il corpo era lì.")).toEqual([]);
  expect(measurablyWorse("They solve real-life problems.", "They solve real life problems.")).toEqual([]);
  expect(measurablyWorse("The Sun rose.", "The sun rose.")).toEqual([]);
  expect(measurablyWorse("Die Sonne stehe", "Die Sonne stehe.")).toEqual(["final_punctuation"]);
  expect(measurablyWorse("the giant tortoise lives in the galápagos.", "The giant tortoise lives in the Galápagos.")).toEqual(["name_case", "sentence_case"]);
  expect(measurablyWorse("We ate well, the beer was cold.", "We ate well. The beer was cold.")).toEqual(["run_on", "sentence_case"]);
  expect(measurablyWorse("Are you ready.", "Are you ready?")).toEqual(["final_mark"]);
  expect(measurablyWorse("It costs $1.000", "It costs $1,000.")).toBeNull();
  expect(measurablyWorse("The balance is -1,000", "The balance is 1,000.")).toBeNull();
  expect(measurablyWorse("Are you ready. Yes.", "Are you ready? Yes.")).toEqual(["final_mark"]);
  expect(measurablyWorse("We ate well.", "We ate fine.")).toBeNull();
});

test("misheard clips go to a person; the rest give pairs whose target never adds words", () => {
  const clip = (file, text, reference) => ({ file, lang: "en", sentence_id: file, source: "t", text, reference });
  const { pairs, queue } = candidatePairs([
    clip("a", "we ate well, the beer was cold.", "We ate well. The beer was cold."),
    clip("b", "The plan is fine, thanks.", "The plan is fine thanks."),
    clip("c", "Call Mary at nine.", "Call Marie at nine."),
  ]);
  expect(queue.map((q) => [q.file, q.class])).toEqual([["c", "names"]]);
  const real = pairs.filter((p) => p.slice === "real_speech");
  expect(real.map((p) => [p.file, p.class])).toEqual([["a", "fix:run_on+sentence_case"], ["b", "keep"]]);
  expect(real[1].target).toBe("The plan is fine, thanks.");
  const stumble = pairs.find((p) => p.slice === "disfluency" && p.file === "b");
  expect(stumble.target).toBe("The plan is fine, thanks.");
  expect(stumble.input).toMatch(/\b(um|uh|erm|hmm),/);
  expect(injectDisfluency("text", "xx", "k")).toBeNull();
  for (let k = 0; k < 50; k++) expect(injectDisfluency("I am not happy", "en", "k" + k)).not.toMatch(/not not/);
  const twice = candidatePairs([clip("x", "Hi there.", "Hi there."), { ...clip("y", "Hi there.", "Hi there."), sentence_id: "other" }]).pairs;
  expect(new Set(twice.map((p) => p.split)).size).toBe(1);
  expect(twice.filter((p) => p.slice === "identity")).toHaveLength(1);
});

test("the mix follows plan 084 and reports the slice it cannot fill", () => {
  const pairs = [];
  for (const slice of ["real_speech", "disfluency", "identity"])
    for (const language of ["en", "de", "fr"]) for (let i = 0; i < 200; i++) pairs.push({ slice, language, class: "x", input: slice + language + i, target: "t" });
  const mix = buildMix(pairs);
  expect(mix.unfilled).toEqual(["hard"]);
  const count = (slice) => mix.pairs.filter((p) => p.slice === slice).length;
  expect(count("real_speech") / mix.pairs.length).toBeCloseTo(0.35 / 0.85, 1);
  expect(count("disfluency")).toBe(count("identity"));
  const other = mix.pairs.filter((p) => p.language !== "en").length / mix.pairs.length;
  expect(other).toBeGreaterThanOrEqual(0.25);
  expect(other).toBeLessThanOrEqual(0.3);
  expect(mix.plannedTotal).toBe(Math.round(mix.pairs.length / 0.85));
});
