import { expect, it } from "vitest";
import { shouldShowIndicOutput } from "@/lib/indic-output";
import { defaultWritingSettings } from "@/types/writing";

it("hides Indic output controls for English and European-only dictation", () => {
  expect(shouldShowIndicOutput({
    speechLanguage: "en",
    finalTextLanguage: "same_as_transcript",
    indicOutput: defaultWritingSettings.indic_output,
  })).toBe(false);
  expect(shouldShowIndicOutput({
    speechLanguage: "de",
    finalTextLanguage: "fr",
    indicOutput: defaultWritingSettings.indic_output,
  })).toBe(false);
});

it("shows Indic output controls when the spoken or final language needs them", () => {
  for (const language of ["bn-BD", "hi_IN", "ur-PK"]) {
    expect(shouldShowIndicOutput({
      speechLanguage: language,
      finalTextLanguage: "same_as_transcript",
      indicOutput: defaultWritingSettings.indic_output,
    })).toBe(true);
  }
  expect(shouldShowIndicOutput({
    speechLanguage: "en",
    finalTextLanguage: "hi",
    indicOutput: defaultWritingSettings.indic_output,
  })).toBe(true);
});

it("never hides a saved non-default Indic choice", () => {
  expect(shouldShowIndicOutput({
    speechLanguage: "en",
    finalTextLanguage: "same_as_transcript",
    indicOutput: {
      ...defaultWritingSettings.indic_output,
      ur: { ...defaultWritingSettings.indic_output.ur, script: "romanized" },
    },
  })).toBe(true);
});
