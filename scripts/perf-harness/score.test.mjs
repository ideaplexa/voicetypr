import { describe, expect, it } from "vitest";
import {
  commandWordsLeft,
  markAgreement,
  pairedComparison,
  phantomReasons,
  pncTokens,
  rateWithInterval,
  scoreClip,
  wilson,
} from "./score.mjs";

describe("scoreClip", () => {
  it("ignores case and punctuation in the word error rate but not in the second score", () => {
    const score = scoreClip({ reference: "Paris is big.", hypothesis: "paris is big", lang: "en" });
    expect(score.wer).toBe(0);
    expect(score.pnc_errors).toBe(2);
    expect(score.ref_pnc_tokens).toBe(4);
  });

  it("does not count curly against straight apostrophes", () => {
    expect(pncTokens("l’homme")).toEqual(pncTokens("l'homme"));
  });

  it("flags an English answer to a German request", () => {
    const score = scoreClip({
      reference: "Der Hund läuft schnell über die große Wiese und bellt laut.",
      hypothesis: "The dog runs quickly across the big meadow and it barks loudly.",
      lang: "de",
    });
    expect(score.wrong_language).toBe("en");
  });

  it("does not flag a close transcript in a neighbouring language's words", () => {
    const score = scoreClip({
      reference: "A praia é o lugar favorito da cidade e fica a dez minutos do centro.",
      hypothesis: "A praia é o lugar favorito da cidade e fica a dez minutos do centro.",
      lang: "pt",
    });
    expect(score.wrong_language).toBeNull();
  });

  it("flags a sentence that starts in Spanish and drifts into English", () => {
    const score = scoreClip({
      reference:
        "Durante muchos años y hasta hoy mismo, casi todos los vecinos del barrio antiguo tienen en común dos costumbres claras: que el mercado abre muy temprano cada sábado y que la panadería cierra a las tres.",
      hypothesis:
        "Durante muchos años y hasta hoy mismo, casi todos los vecinos del barrio antiguo tienen en común dos costumbres claras que el mercado abre muy temprano cada sábado, and that the bakery in the old town is closed at three in the afternoon.",
      lang: "es",
    });
    expect(score.wer).toBeLessThan(0.5);
    expect(score.wrong_language).toBe("en");
  });

  it("does not call a German list with place names in English", () => {
    const score = scoreClip({
      reference: "Wir waren in Berlin, in Paris, in Rom, in Wien und in Prag.",
      hypothesis: "Wir waren in Berlin in Paris in Rom in Wien in Prag und in London.",
      lang: "de",
    });
    expect(score.wrong_language).toBeNull();
  });

  it("marks empty output", () => {
    expect(scoreClip({ reference: "Hallo Welt", hypothesis: "  ", lang: "de" }).empty).toBe(true);
  });
});

describe("phantomReasons", () => {
  it("catches caption credits and loops the reference does not have", () => {
    expect(phantomReasons("Guten Morgen.", "Guten Morgen. Untertitel im Auftrag des ZDF")).toContain("phrase:untertitel");
    expect(phantomReasons("one two three", "one two three one two three one two three")).toEqual(
      expect.arrayContaining([expect.stringMatching(/^repeat:/), "too-long"]),
    );
    expect(phantomReasons("Ein ganz normaler Satz.", "Ein ganz normaler Satz.")).toEqual([]);
  });
});

describe("intervals", () => {
  const clips = Array.from({ length: 50 }, (_, i) => ({ word_errors: i % 5, ref_words: 10 }));

  it("brackets the corpus error rate and repeats exactly with the same seed", () => {
    const first = rateWithInterval(clips, "word_errors", "ref_words");
    expect(first.value).toBeCloseTo(0.2);
    expect(first.low).toBeLessThan(0.2);
    expect(first.high).toBeGreaterThan(0.2);
    expect(rateWithInterval(clips, "word_errors", "ref_words")).toEqual(first);
  });

  it("says a clearly better engine wins almost every resample", () => {
    const pairs = clips.map((b) => ({ a: { word_errors: 0, ref_words: 10 }, b }));
    expect(pairedComparison(pairs, "word_errors", "ref_words").a_better_share).toBeGreaterThan(0.99);
  });

  it("gives a Wilson interval that stays inside 0..1", () => {
    const share = wilson(0, 100);
    expect(share.value).toBe(0);
    expect(share.low).toBe(0);
    expect(share.high).toBeGreaterThan(0.03);
    expect(share.high).toBeLessThan(0.04);
  });
});

describe("spoken punctuation scoring", () => {
  it("counts marks that land in the right place and commands left as words", () => {
    const reference = "Anamnese:\nDer Patient, 47 Jahre.";
    expect(markAgreement(reference, "Anamnese:\nDer Patient, 47 Jahre.")).toEqual({
      shared: 4,
      reference_marks: 4,
      output_marks: 4,
    });
    expect(markAgreement(reference, "Anamnese Doppelpunkt neue Zeile Der Patient Komma 47 Jahre.").shared).toBe(1);
    expect(commandWordsLeft("Anamnese Doppelpunkt neue Zeile Der Patient Komma 47 Jahre punkt", "de")).toBe(4);
    expect(commandWordsLeft("trois point virgule deux", "fr")).toBe(1);
    expect(commandWordsLeft("Komma Komma", "de")).toBe(2);
  });
});
