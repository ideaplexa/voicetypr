import { describe, expect, it } from "vitest";
import { localLightCanRunClean, resolvePolishReadiness } from "@/lib/polish-ready";
import type { LocalLightStatus } from "@/types";

const installedLocalLight: LocalLightStatus = {
  supported: true,
  enabled: true,
  published: false,
  platform: "macos",
  download_size: 100,
  installed_size: 100,
  model_size: 100,
  state: { state: "ready" },
};

describe("resolvePolishReadiness", () => {
  it("distinguishes working, configured-but-off, and unconnected Polish", () => {
    expect(resolvePolishReadiness({
      aiEnabled: true,
      polishReady: true,
      preset: "CleanDictation",
    })).toBe("works");
    expect(resolvePolishReadiness({
      aiEnabled: false,
      polishReady: true,
      preset: "PersonalDictation",
    })).toBe("turn_on");
    expect(resolvePolishReadiness({
      aiEnabled: false,
      polishReady: false,
      preset: "PersonalDictation",
    })).toBe("needs_provider");
  });

  it("requires a selected non-off style before saying Polish works", () => {
    expect(resolvePolishReadiness({
      aiEnabled: true,
      polishReady: true,
      preset: "PersonalDictation",
    })).toBe("turn_on");
  });

  it("treats an installed eligible Local Light as a real Polish source", () => {
    const input = {
      aiEnabled: false,
      polishReady: false,
      localLight: installedLocalLight,
      keepWords: false,
      finalTextLanguage: "same_as_transcript",
      transcriptionTask: "transcribe" as const,
    };
    expect(localLightCanRunClean(input)).toBe(true);
    expect(resolvePolishReadiness({ ...input, preset: "CleanDictation" })).toBe("works");
  });

  it.each([
    ["keep words is on", { keepWords: true }],
    ["the final language differs", { finalTextLanguage: "hi" }],
    ["the model is not ready", { localLight: { ...installedLocalLight, state: { state: "not_installed" as const } } }],
    ["the feature is off", { localLight: { ...installedLocalLight, enabled: false } }],
    ["a provider is configured", { polishReady: true }],
  ])("does not use Local Light when %s", (_name, override) => {
    expect(localLightCanRunClean({
      polishReady: false,
      localLight: installedLocalLight,
      keepWords: false,
      finalTextLanguage: "same_as_transcript",
      ...override,
    })).toBe(false);
  });
});
