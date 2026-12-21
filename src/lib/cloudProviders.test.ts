import { describe, expect, it } from "vitest";
import { CLOUD_PROVIDERS, resolveCloudModelLabel } from "./cloudProviders";
import { getModelDisplayName } from "./model-display";

describe("resolveCloudModelLabel", () => {
  const availableModels = [
    { id: "whisper-large-v3-turbo", display_name: "Whisper Large v3 Turbo" },
    { id: "whisper-large-v3", display_name: "Whisper Large v3" },
  ];


  it("exposes Gemini, Meta Muse, and AssemblyAI as first-class cloud providers", () => {
    expect(CLOUD_PROVIDERS.gemini).toMatchObject({
      id: "gemini",
      engine: "gemini",
      displayName: "Gemini",
      providerName: "Gemini",
      description: "Cloud speech transcription via Google Gemini",
      docsUrl: "https://ai.google.dev/gemini-api/docs/audio",
    });
    expect(CLOUD_PROVIDERS.muse).toMatchObject({
      id: "muse",
      engine: "muse",
      displayName: "Meta Muse",
      providerName: "Meta Muse",
      description: "Cloud speech transcription via Meta Muse Voice",
      docsUrl: "https://dev.meta.ai/docs/api-reference/voice/realtime",
    });
    expect(getModelDisplayName("gemini")).toBe("Gemini (Cloud)");
    expect(getModelDisplayName("gemini-transcribe-1")).toBe("Gemini Transcribe 1");
    expect(CLOUD_PROVIDERS.assemblyai).toMatchObject({
      id: "assemblyai",
      engine: "assemblyai",
      displayName: "AssemblyAI",
      providerName: "AssemblyAI",
      docsUrl: "https://www.assemblyai.com/docs/speech-to-text",
    });
    expect(getModelDisplayName("muse")).toBe("Meta Muse (Cloud)");
    expect(getModelDisplayName("muse-voice-transcribe-1.0")).toBe("Muse Voice Transcribe 1.0");
    expect(getModelDisplayName("assemblyai")).toBe("AssemblyAI (Cloud)");
    expect(getModelDisplayName("universal-3-pro")).toBe("Universal-3 Pro");
    expect(getModelDisplayName("universal-2")).toBe("Universal-2");
  });

  it("returns the friendly label for the selected API model", () => {
    expect(
      resolveCloudModelLabel({
        underlying_model: "whisper-large-v3",
        available_models: availableModels,
      }),
    ).toBe("Whisper Large v3");
  });

  it("falls back to the curated default instead of exposing an unknown API id", () => {
    expect(
      resolveCloudModelLabel({
        underlying_model: "unknown-api-model",
        available_models: availableModels,
      }),
    ).toBe("Whisper Large v3 Turbo");
  });

  it("returns undefined when the backend provides no curated options", () => {
    expect(
      resolveCloudModelLabel({
        underlying_model: "raw-api-id",
        available_models: [],
      }),
    ).toBeUndefined();
  });
});
