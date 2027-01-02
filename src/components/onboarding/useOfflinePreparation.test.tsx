import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { suggestedSpeechLanguage, supportsSpokenLanguage, useOfflinePreparation } from "@/components/onboarding/useOfflinePreparation";
import type { OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import type { AppSettings, ModelInfo } from "@/types";
import catalog from "../../../src-tauri/src/tinyasr/catalog.json";

const mocks = vi.hoisted(() => ({ settings: { speech_language: "en", current_model: "base.en", current_model_engine: "whisper" }, save: vi.fn() }));
const tauri = vi.hoisted(() => ({ invoke: vi.fn() }));
const toasts = vi.hoisted(() => ({ error: vi.fn() }));
const events = vi.hoisted(() => new Map<string, (payload: unknown) => void>());
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings: mocks.settings, updateSettings: mocks.save }) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: tauri.invoke }));
vi.mock("sonner", () => ({ toast: { error: toasts.error, success: vi.fn(), info: vi.fn() } }));
vi.mock("@/hooks/useTauriEvent", () => ({
  useTauriEvent: (name: string, handler: (payload: unknown) => void) => events.set(name, handler),
}));
const english: ModelInfo = { name: "base.en", display_name: "English", engine: "whisper", kind: "local", recommended: true,
  downloaded: false, requires_setup: false, size: 100, url: "", sha256: "", speed_score: 5, accuracy_score: 5 };
const multilingual: ModelInfo = { ...english, name: "base", display_name: "Multilingual", recommended: false };
function management() {
  return { models: { "base.en": english, base: multilingual }, modelOrder: ["base.en", "base"], isLoading: false,
    verifyingModels: new Set<string>(), downloadProgress: {}, downloadModel: vi.fn().mockResolvedValue(undefined) } as unknown as OnboardingDesktopProps["modelManagement"];
}
beforeEach(() => {
  localStorage.clear();
  events.clear();
  tauri.invoke.mockReset();
  toasts.error.mockReset();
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
  expect(supportsSpokenLanguage({ ...multilingual, engine: "tinyasr", supported_languages: [] }, "bn")).toBe(false);
  expect(supportsSpokenLanguage({ ...multilingual, engine: "tinyasr", supported_languages: ["auto", "bn"] }, "bn")).toBe(true);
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

it("recommends Ultra for English and Polish, Nano for ar/ja/ko/vi, and keeps a saved pick", async () => {
  const local = (name: string, extra: Partial<ModelInfo>): ModelInfo => ({
    ...english,
    name,
    display_name: name,
    supported_languages: undefined,
    ...extra,
  });
  const cohereLanguages = ["en", "ar", "ja", "ko", "vi", "pl"];
  const models: Record<string, ModelInfo> = {
    "base.en": local("base.en", { recommended: false, accuracy_score: 5, speed_score: 8 }),
    "parakeet-tdt-0.6b-v2": local("parakeet-tdt-0.6b-v2", { recommended: false, accuracy_score: 8, speed_score: 9, supported_languages: ["en"] }),
    "parakeet-tdt-0.6b-v3": local("parakeet-tdt-0.6b-v3", { recommended: true, accuracy_score: 9, speed_score: 9, supported_languages: ["en", "de"] }),
    "nemotron-multilingual-1120ms": local("nemotron-multilingual-1120ms", { recommended: false, accuracy_score: 9, speed_score: 8, supported_languages: ["en", "ja"] }),
    "large-v3-turbo": local("large-v3-turbo", { recommended: true, accuracy_score: 9, speed_score: 7 }),
    "cohere-transcribe-2-8bit": local("cohere-transcribe-2-8bit", { engine: "parakeet", recommended: false, accuracy_score: 10, speed_score: 6, supported_languages: cohereLanguages }),
    "cohere-transcribe-2-nano-8bit": local("cohere-transcribe-2-nano-8bit", { engine: "parakeet", recommended: true, accuracy_score: 10, speed_score: 7, supported_languages: cohereLanguages }),
    "parakeet-ultra": local("parakeet-ultra", { engine: "parakeet", recommended: true, accuracy_score: 10, speed_score: 9, supported_languages: ["en", "de", "pl"] }),
  };
  const management = {
    models,
    modelOrder: Object.keys(models),
    isLoading: false,
    verifyingModels: new Set<string>(),
    downloadProgress: {},
    downloadModel: vi.fn().mockResolvedValue(undefined),
  } as unknown as OnboardingDesktopProps["modelManagement"];

  mocks.settings.current_model = "";
  for (const language of cohereLanguages) {
    mocks.settings.speech_language = language;
    const view = renderHook(() => useOfflinePreparation(management));
    await act(async () => {});
    const expected = ["en", "pl"].includes(language) ? "parakeet-ultra" : "cohere-transcribe-2-nano-8bit";
    expect(view.result.current.bestMatch).toBe(expected);
    expect(view.result.current.recommended).toBe(expected);
    view.unmount();
  }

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

const tinyasrModel = (extra: Partial<ModelInfo> = {}): ModelInfo => ({
  name: "tinyasr",
  display_name: "TinyASR",
  engine: "tinyasr",
  kind: "local",
  recommended: false,
  downloaded: false,
  requires_setup: false,
  size: 0,
  url: "",
  sha256: "",
  speed_score: 0,
  accuracy_score: 0,
  supported_languages: [],
  ...extra,
});

const packStatuses = (installed: Set<string>) =>
  catalog.packs.map(({ id, languages, sizeBytes }) => ({
    id,
    languages,
    downloadBytes: sizeBytes + 5_814_857,
    diskBytes: installed.has(id) ? sizeBytes : 0,
    installed: installed.has(id),
  }));

it("recommends and downloads TinyASR for Bangla and selects it once the pack is ready", async () => {
  localStorage.setItem("onboarding-language-chosen", "bn");
  Object.assign(mocks.settings, { speech_language: "bn", current_model: "large-v3-turbo", current_model_engine: "whisper" });
  const turbo: ModelInfo = { ...english, name: "large-v3-turbo", display_name: "Large v3 Turbo", engine: "whisper", recommended: true, downloaded: true, accuracy_score: 9, speed_score: 7 };
  const tiny = tinyasrModel();
  const installed = new Set<string>();
  let finishPack: () => void = () => undefined;
  tauri.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    switch (command) {
      case "get_model_recommendation":
        return { engine: "tinyasr", model: "bn", label: "TinyASR (bn)", packs: ["bn"] };
      case "tinyasr_packs":
        return packStatuses(installed);
      case "change_tinyasr_pack": {
        const id = String(args?.id);
        let resolvePack: () => void = () => undefined;
        const pending = new Promise<void>((resolve) => { resolvePack = resolve; });
        finishPack = () => {
          installed.add(id);
          tiny.downloaded = true;
          const languages = catalog.packs.find((pack) => pack.id === id)?.languages ?? [];
          tiny.supported_languages = [...new Set(["auto", ...(tiny.supported_languages ?? []), ...languages])];
          resolvePack();
        };
        await pending;
        return null;
      }
      default:
        return null;
    }
  });
  const management = {
    models: { "large-v3-turbo": turbo, tinyasr: tiny },
    modelOrder: ["large-v3-turbo", "tinyasr"],
    isLoading: false,
    verifyingModels: new Set<string>(),
    downloadProgress: {},
    downloadModel: vi.fn().mockResolvedValue(undefined),
    loadModels: vi.fn(async () => undefined),
  } as unknown as OnboardingDesktopProps["modelManagement"];
  const { result, rerender } = renderHook(() => useOfflinePreparation(management));
  await act(async () => {});
  expect(result.current.bestMatch).toBe("tinyasr");
  expect(result.current.recommended).toBe("tinyasr");
  expect(result.current.showTinyAsr).toBe(true);
  expect(result.current.ready).toBe(false);

  let preparing: Promise<void> = Promise.resolve();
  act(() => { preparing = result.current.prepare("tinyasr"); });
  await waitFor(() =>
    expect(tauri.invoke).toHaveBeenCalledWith("change_tinyasr_pack", { id: "bn", download: true }),
  );
  act(() => events.get("tinyasr-progress")?.({ id: "bn", percent: 42 }));
  expect(result.current.tinyasrProgress).toBe(42);
  const changes = () => tauri.invoke.mock.calls.filter(([command]) => command === "change_tinyasr_pack");
  expect(changes()).toHaveLength(1);
  await act(async () => {
    result.current.download("tinyasr");
    await result.current.prepare("tinyasr");
  });
  expect(changes()).toHaveLength(1);
  expect(result.current.tinyasrProblem).toBeNull();
  expect(toasts.error).not.toHaveBeenCalled();
  await act(async () => { finishPack(); await preparing; });
  rerender();
  await act(async () => {});
  expect(mocks.save).toHaveBeenLastCalledWith({ current_model: "tinyasr", current_model_engine: "tinyasr" });
  rerender();
  expect(result.current.ready).toBe(true);
  expect(management.downloadModel).not.toHaveBeenCalled();
});

it("downloads every needed pack for a multi-language profile", async () => {
  localStorage.setItem("onboarding-language-chosen", "bn");
  Object.assign(mocks.settings, { speech_language: "bn", current_model: "", current_model_engine: "whisper" });
  const tiny = tinyasrModel();
  const installed = new Set<string>();
  const changes: string[] = [];
  tauri.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    switch (command) {
      case "get_model_recommendation":
        return { engine: "tinyasr", model: "bn", label: "TinyASR (bn)", packs: ["bn", "en-ru-uk"] };
      case "tinyasr_packs":
        return packStatuses(installed);
      case "change_tinyasr_pack": {
        const id = String(args?.id);
        changes.push(id);
        installed.add(id);
        return null;
      }
      default:
        return null;
    }
  });
  const management = {
    models: { tinyasr: tiny },
    modelOrder: ["tinyasr"],
    isLoading: false,
    verifyingModels: new Set<string>(),
    downloadProgress: {},
    downloadModel: vi.fn().mockResolvedValue(undefined),
    loadModels: vi.fn(async () => undefined),
  } as unknown as OnboardingDesktopProps["modelManagement"];
  const { result } = renderHook(() => useOfflinePreparation(management));
  await act(async () => {});
  await act(async () => { await result.current.prepare("tinyasr"); });
  expect(changes).toEqual(["bn", "en-ru-uk"]);
  expect(mocks.save).toHaveBeenCalledWith({ current_model: "tinyasr", current_model_engine: "tinyasr" });
});

it("stops queueing remaining packs when the language changes mid-download", async () => {
  localStorage.setItem("onboarding-language-chosen", "bn");
  Object.assign(mocks.settings, { speech_language: "bn", current_model: "", current_model_engine: "whisper" });
  const tiny = tinyasrModel();
  const ultra: ModelInfo = {
    ...english,
    name: "parakeet-ultra",
    display_name: "Parakeet Ultra",
    engine: "parakeet",
    recommended: true,
    downloaded: false,
    supported_languages: ["en"],
    accuracy_score: 10,
    speed_score: 9,
  };
  const installed = new Set<string>();
  const changes: string[] = [];
  let releaseFirst: () => void = () => undefined;
  tauri.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    switch (command) {
      case "get_model_recommendation":
        return mocks.settings.speech_language === "bn"
          ? { engine: "tinyasr", model: "bn", label: "TinyASR (bn)", packs: ["bn", "en-ru-uk"] }
          : { engine: "parakeet", model: "parakeet-ultra", label: "Parakeet Ultra" };
      case "tinyasr_packs":
        return packStatuses(installed);
      case "change_tinyasr_pack": {
        const id = String(args?.id);
        changes.push(id);
        if (id === "bn") {
          let resolve: () => void = () => undefined;
          const pending = new Promise<void>((done) => { resolve = done; });
          releaseFirst = resolve;
          await pending;
        }
        installed.add(id);
        return null;
      }
      case "cancel_tinyasr_download":
        return null;
      default:
        return null;
    }
  });
  const management = {
    models: { tinyasr: tiny, "parakeet-ultra": ultra },
    modelOrder: ["parakeet-ultra", "tinyasr"],
    isLoading: false,
    verifyingModels: new Set<string>(),
    downloadProgress: {},
    downloadModel: vi.fn().mockResolvedValue(undefined),
    loadModels: vi.fn(async () => undefined),
  } as unknown as OnboardingDesktopProps["modelManagement"];
  const { result } = renderHook(() => useOfflinePreparation(management));
  await act(async () => {});
  let preparing: Promise<void> = Promise.resolve();
  act(() => { preparing = result.current.prepare("tinyasr"); });
  await waitFor(() => expect(changes).toEqual(["bn"]));
  await act(async () => { await result.current.changeLanguage("en"); });
  await act(async () => { releaseFirst(); await preparing; });
  expect(changes).toEqual(["bn"]);
  expect(tauri.invoke).toHaveBeenCalledWith("cancel_tinyasr_download");
  expect(mocks.settings.current_model).not.toBe("tinyasr");
});

it("keeps Parakeet Ultra for English and never starts a TinyASR download", async () => {
  localStorage.setItem("onboarding-language-chosen", "en");
  Object.assign(mocks.settings, { speech_language: "en", current_model: "", current_model_engine: "whisper" });
  const ultra: ModelInfo = {
    ...english,
    name: "parakeet-ultra",
    display_name: "Parakeet Ultra",
    engine: "parakeet",
    recommended: true,
    downloaded: false,
    supported_languages: ["en", "de"],
    accuracy_score: 10,
    speed_score: 9,
  };
  const tiny = tinyasrModel();
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === "get_model_recommendation") {
      return { engine: "parakeet", model: "parakeet-ultra", label: "Parakeet Ultra" };
    }
    if (command === "tinyasr_packs") return packStatuses(new Set());
    return null;
  });
  const downloadModel = vi.fn().mockResolvedValue(undefined);
  const management = {
    models: { "parakeet-ultra": ultra, tinyasr: tiny },
    modelOrder: ["parakeet-ultra", "tinyasr"],
    isLoading: false,
    verifyingModels: new Set<string>(),
    downloadProgress: {},
    downloadModel,
    loadModels: vi.fn(async () => undefined),
  } as unknown as OnboardingDesktopProps["modelManagement"];
  const { result } = renderHook(() => useOfflinePreparation(management));
  await act(async () => {});
  expect(result.current.bestMatch).toBe("parakeet-ultra");
  expect(result.current.recommended).toBe("parakeet-ultra");
  expect(result.current.showTinyAsr).toBe(false);
  await act(async () => { result.current.download("parakeet-ultra"); });
  await waitFor(() => expect(downloadModel).toHaveBeenCalledWith("parakeet-ultra"));
  expect(tauri.invoke).not.toHaveBeenCalledWith("change_tinyasr_pack", expect.anything());
});
