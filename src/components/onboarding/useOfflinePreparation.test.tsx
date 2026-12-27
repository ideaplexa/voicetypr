import { act, renderHook } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { suggestedSpeechLanguage, supportsSpokenLanguage, useOfflinePreparation } from "@/components/onboarding/useOfflinePreparation";
import type { OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import type { AppSettings, ModelInfo } from "@/types";

const mocks = vi.hoisted(() => ({ settings: { speech_language: "en", current_model: "base.en", current_model_engine: "whisper" }, save: vi.fn() }));
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings: mocks.settings, updateSettings: mocks.save }) }));
const english: ModelInfo = { name: "base.en", display_name: "English", engine: "whisper", kind: "local", recommended: true,
  downloaded: false, requires_setup: false, size: 100, url: "", sha256: "", speed_score: 5, accuracy_score: 5 };
const multilingual: ModelInfo = { ...english, name: "base", display_name: "Multilingual", recommended: false };
function management() {
  return { models: { "base.en": english, base: multilingual }, modelOrder: ["base.en", "base"], isLoading: false,
    verifyingModels: new Set<string>(), downloadProgress: {}, downloadModel: vi.fn().mockResolvedValue(undefined) } as unknown as OnboardingDesktopProps["modelManagement"];
}
beforeEach(() => {
  localStorage.clear();
  Object.assign(mocks.settings, { speech_language: "en", current_model: "base.en", current_model_engine: "whisper" });
  mocks.save.mockReset();
  mocks.save.mockImplementation(async (updates: Partial<AppSettings>) => { Object.assign(mocks.settings, updates); });
  vi.spyOn(navigator, "languages", "get").mockReturnValue(["en-US"]);
});

it("suggests a supported system language, preserves a saved language, and falls back to English", () => {
  expect(suggestedSpeechLanguage("en", ["bn-BD"])).toBe("bn");
  expect(suggestedSpeechLanguage("fr", ["bn-BD"])).toBe("fr");
  expect(suggestedSpeechLanguage("en", ["xx-XX"])).toBe("en");
  expect(supportsSpokenLanguage(english, "bn")).toBe(false);
  expect(supportsSpokenLanguage(multilingual, "bn")).toBe(true);
  expect(supportsSpokenLanguage({ ...multilingual, supported_languages: ["en", "de"] }, "bn")).toBe(false);
});

it("persists a locale suggestion with a compatible model before recommending it", async () => {
  vi.spyOn(navigator, "languages", "get").mockReturnValue(["bn-BD"]);
  const { result, rerender } = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  expect(mocks.save).toHaveBeenCalledWith({ speech_language: "bn", current_model: "base", current_model_engine: "whisper" });
  rerender();
  expect(result.current.language).toBe("bn");
  expect(result.current.recommended).toBe("base");
});

it("keeps an explicit English choice on relaunch instead of suggesting the locale again", async () => {
  vi.spyOn(navigator, "languages", "get").mockReturnValue(["bn-BD"]);
  const first = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  await act(async () => first.result.current.changeLanguage("en"));
  first.unmount();
  mocks.save.mockClear();
  const next = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  expect(next.result.current.language).toBe("en");
  expect(mocks.save).not.toHaveBeenCalled();
});

it("saves the picked language again once another computer is the source", async () => {
  // With no computer active yet, the backend narrows Swahili to the current cloud model's English.
  mocks.save.mockImplementation(async (updates: Partial<AppSettings>) => {
    Object.assign(mocks.settings, updates, updates.speech_language === "sw" && !remoteActive ? { speech_language: "en" } : {});
  });
  let remoteActive = false;
  const { result, rerender } = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  await act(async () => result.current.changeLanguage("sw"));
  rerender();
  expect(result.current.language).toBe("en");

  remoteActive = true;
  await act(async () => result.current.reapplyLanguage());
  rerender();
  expect(mocks.save).toHaveBeenLastCalledWith({ speech_language: "sw" });
  expect(result.current.language).toBe("sw");
});

it("replays the suggested language and a pick from before a relaunch once another computer is the source", async () => {
  let remoteActive = false;
  mocks.save.mockImplementation(async (updates: Partial<AppSettings>) => {
    Object.assign(mocks.settings, updates, updates.speech_language === "sw" && !remoteActive ? { speech_language: "en" } : {});
  });
  vi.spyOn(navigator, "languages", "get").mockReturnValue(["sw-KE"]);
  const suggested = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  expect(mocks.settings.speech_language).toBe("en");
  remoteActive = true;
  await act(async () => suggested.result.current.reapplyLanguage());
  expect(mocks.settings.speech_language).toBe("sw");

  remoteActive = false;
  await act(async () => suggested.result.current.changeLanguage("sw"));
  suggested.unmount();
  const relaunched = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  expect(mocks.settings.speech_language).toBe("en");
  mocks.save.mockClear();
  remoteActive = true;
  await act(async () => relaunched.result.current.reapplyLanguage());
  expect(mocks.save).toHaveBeenCalledWith({ speech_language: "sw" });
  expect(mocks.settings.speech_language).toBe("sw");
});

it("never replays a language whose save failed", async () => {
  const { result } = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  await act(async () => result.current.changeLanguage("de"));
  mocks.save.mockRejectedValueOnce(new Error("offline"));
  await act(async () => result.current.changeLanguage("fr"));
  await act(async () => result.current.reapplyLanguage());
  expect(mocks.save).toHaveBeenLastCalledWith({ speech_language: "de" });
});

it("keeps a pick made while the model list is loading over the one stored from before", async () => {
  localStorage.setItem("onboarding-language-chosen", "de");
  const loading = { ...management(), isLoading: true } as OnboardingDesktopProps["modelManagement"];
  let models = loading;
  const { result, rerender } = renderHook(() => useOfflinePreparation(models));
  let finish = () => {};
  mocks.save.mockImplementationOnce(() => new Promise<void>((resolve) => { finish = resolve; }));
  let saving: Promise<unknown> = Promise.resolve();
  act(() => { saving = result.current.changeLanguage("fr"); });
  models = management();
  rerender();
  await act(async () => {});
  await act(async () => { finish(); await saving; });
  await act(async () => result.current.reapplyLanguage());
  expect(mocks.save).toHaveBeenLastCalledWith({ speech_language: "fr" });
});

it("replays a pick that is still saving, not the one before it", async () => {
  let finish = () => {};
  const { result } = renderHook(() => useOfflinePreparation(management()));
  await act(async () => {});
  await act(async () => result.current.changeLanguage("de"));
  mocks.save.mockImplementationOnce(() => new Promise<void>((resolve) => { finish = resolve; }));
  let saving: Promise<unknown> = Promise.resolve();
  act(() => { saving = result.current.changeLanguage("fr"); });
  await act(async () => result.current.reapplyLanguage());
  expect(mocks.save).toHaveBeenLastCalledWith({ speech_language: "fr" });
  await act(async () => { finish(); await saving; });
});

it("recommends the bake-off flagship for English and Nano 8-bit for Japanese, keeping a saved pick", async () => {
  const local = (name: string, extra: Partial<ModelInfo>): ModelInfo => ({
    ...english,
    name,
    display_name: name,
    supported_languages: undefined,
    ...extra,
  });
  const models: Record<string, ModelInfo> = {
    "base.en": local("base.en", { recommended: false, accuracy_score: 5, speed_score: 8 }),
    "parakeet-tdt-0.6b-v2": local("parakeet-tdt-0.6b-v2", { recommended: false, accuracy_score: 8, speed_score: 9, supported_languages: ["en"] }),
    "parakeet-tdt-0.6b-v3": local("parakeet-tdt-0.6b-v3", { recommended: true, accuracy_score: 9, speed_score: 9, supported_languages: ["en", "de"] }),
    "nemotron-multilingual-1120ms": local("nemotron-multilingual-1120ms", { recommended: false, accuracy_score: 9, speed_score: 8, supported_languages: ["en", "ja"] }),
    "large-v3-turbo": local("large-v3-turbo", { recommended: true, accuracy_score: 9, speed_score: 7, supported_languages: ["en", "ja"] }),
    "cohere-transcribe-2-nano-8bit": local("cohere-transcribe-2-nano-8bit", { recommended: true, accuracy_score: 10, speed_score: 7, supported_languages: ["en", "ja"] }),
    "parakeet-ultra": local("parakeet-ultra", { recommended: true, accuracy_score: 10, speed_score: 9, supported_languages: ["en", "de"] }),
  };
  const order = [
    "base.en",
    "parakeet-tdt-0.6b-v2",
    "parakeet-tdt-0.6b-v3",
    "nemotron-multilingual-1120ms",
    "large-v3-turbo",
    "cohere-transcribe-2-nano-8bit",
    "parakeet-ultra",
  ];
  const management = {
    models,
    modelOrder: order,
    isLoading: false,
    verifyingModels: new Set<string>(),
    downloadProgress: {},
    downloadModel: vi.fn().mockResolvedValue(undefined),
  } as unknown as OnboardingDesktopProps["modelManagement"];

  mocks.settings.current_model = "";
  const englishView = renderHook(() => useOfflinePreparation(management));
  await act(async () => {});
  expect(englishView.result.current.bestMatch).toBe("parakeet-ultra");
  expect(englishView.result.current.recommended).toBe("parakeet-ultra");
  englishView.unmount();

  mocks.settings.speech_language = "ja";
  const japaneseView = renderHook(() => useOfflinePreparation(management));
  await act(async () => {});
  expect(japaneseView.result.current.bestMatch).toBe("cohere-transcribe-2-nano-8bit");
  expect(japaneseView.result.current.recommended).toBe("cohere-transcribe-2-nano-8bit");
  japaneseView.unmount();

  mocks.settings.speech_language = "en";
  mocks.settings.current_model = "parakeet-tdt-0.6b-v2";
  const savedView = renderHook(() => useOfflinePreparation(management));
  await act(async () => {});
  expect(savedView.result.current.recommended).toBe("parakeet-tdt-0.6b-v2");
});

it("warns before downloading an incompatible model and never selects it", async () => {
  mocks.settings.speech_language = "bn";
  mocks.settings.current_model = "base";
  const models = management();
  const { result } = renderHook(() => useOfflinePreparation(models));
  await act(async () => result.current.download("base.en"));
  expect(result.current.warningModel).toBe("base.en");
  expect(models.downloadModel).not.toHaveBeenCalled();
  act(() => result.current.confirmDownload());
  expect(models.downloadModel).toHaveBeenCalledWith("base.en");
  expect(mocks.settings.current_model).toBe("base");
  expect(mocks.settings.speech_language).toBe("bn");
});
