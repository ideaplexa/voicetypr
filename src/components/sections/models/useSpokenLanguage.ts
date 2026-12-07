import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import type { EngineSwitch } from "@/lib/engine-switch";
import type { AppSettings, SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useMemo } from "react";
import { toast } from "sonner";

const log = createLogger("models");

/** The keys `set_speech_language` and `undo_engine_switch` can change. */
const LANGUAGE_KEYS = ["speech_language", "spoken_languages", "current_model", "current_model_engine"] as const;

export function useSpokenLanguage(supportedLanguages?: readonly string[]) {
  const { settings, updateSettings, inSaveQueue, adoptSaved } = useSettings();
  const currentEngine = (settings?.current_model_engine ?? "whisper") as SpeechModelEngine;
  const currentModelName = settings?.current_model ?? "";
  const languageValue = settings?.speech_language ?? "en";
  const spokenLanguages = useMemo(
    () => settings?.spoken_languages ?? [languageValue],
    [settings?.spoken_languages, languageValue],
  );

  const isEnglishOnlyModel = useMemo(() => {
    if (!settings) return false;
    if (currentEngine === "whisper") {
      return /\.en$/i.test(currentModelName);
    }
    if (currentEngine === "parakeet") {
      if (supportedLanguages) {
        return supportedLanguages.length === 1 && supportedLanguages[0] === "en";
      }
      return currentModelName.includes("-v2") || currentModelName === "parakeet-unified-640ms";
    }
    return false;
  }, [currentEngine, currentModelName, settings, supportedLanguages]);

  /** Runs in the settings save queue, then adopts what the backend saved, so no
   * queued snapshot puts back the model the backend just switched. */
  const runAndAdopt = useCallback(
    async <T,>(work: () => Promise<T>): Promise<T> =>
      (inSaveQueue ?? ((queued: () => Promise<T>) => queued()))(async () => {
        const result = await work();
        const saved = await invoke<AppSettings>("get_settings");
        adoptSaved?.(Object.fromEntries(LANGUAGE_KEYS.map((key) => [key, saved[key]])) as Partial<AppSettings>);
        return result;
      }),
    [inSaveQueue, adoptSaved],
  );

  const handleLanguageChange = useCallback(
    async (value: string) => {
      try {
        await updateSettings({ speech_language: value });
      } catch (error) {
        log.error("Failed to update spoken language:", error);
        toast.error("Failed to update spoken language");
      }
    },
    [updateSettings],
  );

  /** On a local model: the backend may switch to a downloaded model that does the language. */
  const chooseLanguageOnDevice = useCallback(
    async (value: string) => {
      try {
        await runAndAdopt(() => invoke<EngineSwitch | null>("set_speech_language", { language: value }));
      } catch (error) {
        log.error("Failed to update spoken language:", error);
        toast.error("Failed to update spoken language");
      }
    },
    [runAndAdopt],
  );

  const handleSpokenLanguagesChange = useCallback(
    async (value: string[]) => {
      try {
        await updateSettings({ spoken_languages: value });
      } catch (error) {
        log.error("Failed to update the languages you speak:", error);
        toast.error("Failed to update the languages you speak");
      }
    },
    [updateSettings],
  );

  const undoEngineSwitch = useCallback(async () => {
    try {
      await runAndAdopt(() => invoke("undo_engine_switch"));
    } catch (error) {
      log.error("Failed to undo the model switch:", error);
      toast.error(typeof error === "string" ? error : "Could not undo the model switch");
    }
  }, [runAndAdopt]);

  return {
    settings,
    updateSettings,
    currentEngine,
    currentModelName,
    languageValue,
    spokenLanguages,
    supportedLanguages,
    isEnglishOnlyModel,
    handleLanguageChange,
    chooseLanguageOnDevice,
    handleSpokenLanguagesChange,
    undoEngineSwitch,
  };
}
