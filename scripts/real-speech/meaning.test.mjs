import assert from "node:assert/strict";
import test from "node:test";
import { meaningChanges } from "./meaning.mjs";

test("an unchanged or lightly cleaned sentence has no meaning change", () => {
  assert.deepEqual(meaningChanges("um we ship on the 12th not the 14th", "We ship on the 12th, not the 14th.", "en"), []);
  assert.deepEqual(meaningChanges("das ist nicht so gut", "Das ist nicht so gut.", "de"), []);
  assert.deepEqual(meaningChanges("o preço é 1.500 reais", "O preço é 1500 reais.", "pt"), []);
});

test("restoring the optional French ne is not a negation change", () => {
  assert.deepEqual(meaningChanges("je sais pas", "Je ne sais pas.", "fr"), []);
});

test("a changed number is flagged", () => {
  assert.deepEqual(meaningChanges("Wir treffen uns um 14 Uhr", "Wir treffen uns um 15 Uhr.", "de"), ["number"]);
});

test("a dropped or added negation is flagged in each language", () => {
  assert.deepEqual(meaningChanges("je ne viens pas demain", "Je viens demain.", "fr"), ["negation"]);
  assert.deepEqual(meaningChanges("eu vou amanhã", "Eu não vou amanhã.", "pt"), ["negation"]);
  assert.deepEqual(meaningChanges("I don't agree", "I agree.", "en"), ["negation"]);
});

test("an output that turned into another language is flagged", () => {
  const reasons = meaningChanges(
    "Das Treffen ist am Montag und wir sind nicht vorbereitet",
    "The meeting is on Monday and we are not prepared.",
    "de",
  );
  assert.ok(reasons.includes("language:en"));
});

test("a sentence the engine already wrote in another language is not blamed on cleanup", () => {
  assert.deepEqual(meaningChanges("and that at the same time the technology has effects", "And that, at the same time, the technology has effects.", "es"), []);
});

test("an output that lost most of the content is flagged", () => {
  assert.deepEqual(meaningChanges("please send the quarterly budget report to finance tomorrow morning", "Send it.", "en"), ["content_lost"]);
});
