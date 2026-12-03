import { expect, test } from "vitest";
import { meaningChanges } from "./meaning.mjs";

test("an unchanged or lightly cleaned sentence has no meaning change", () => {
  expect(meaningChanges("um we ship on the 12th not the 14th", "We ship on the 12th, not the 14th.", "en")).toEqual([]);
  expect(meaningChanges("das ist nicht so gut", "Das ist nicht so gut.", "de")).toEqual([]);
  expect(meaningChanges("o preço é 1.500 reais", "O preço é 1500 reais.", "pt")).toEqual([]);
});

test("restoring the optional French ne is not a negation change", () => {
  expect(meaningChanges("je sais pas", "Je ne sais pas.", "fr")).toEqual([]);
});

test("a changed number is flagged", () => {
  expect(meaningChanges("Wir treffen uns um 14 Uhr", "Wir treffen uns um 15 Uhr.", "de")).toEqual(["number"]);
});

test("a dropped or added negation is flagged in each language", () => {
  expect(meaningChanges("je ne viens pas demain", "Je viens demain.", "fr")).toEqual(["negation"]);
  expect(meaningChanges("eu vou amanhã", "Eu não vou amanhã.", "pt")).toEqual(["negation"]);
  expect(meaningChanges("I don't agree", "I agree.", "en")).toEqual(["negation"]);
});

test("an output that turned into another language is flagged", () => {
  const reasons = meaningChanges(
    "Das Treffen ist am Montag und wir sind nicht vorbereitet",
    "The meeting is on Monday and we are not prepared.",
    "de",
  );
  expect(reasons).toContain("language:en");
});

test("a sentence the engine already wrote in another language is not blamed on cleanup", () => {
  expect(meaningChanges("and that at the same time the technology has effects", "And that, at the same time, the technology has effects.", "es")).toEqual([]);
});

test("an output that lost most of the content is flagged", () => {
  expect(meaningChanges("please send the quarterly budget report to finance tomorrow morning", "Send it.", "en")).toEqual(["content_lost"]);
});
