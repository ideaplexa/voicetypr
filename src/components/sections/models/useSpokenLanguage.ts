import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import type { EngineSwitch } from "@/lib/engine-switch";
import type { AppSettings, SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useLayoutEffect, useMemo, useRef } from "react";
import { toast } from "sonner";

const log = createLogger("models");

type ModelKeys = Pick<AppSettings, "speech_language" | "current_model" | "current_model_engine">;

export function useSpokenLanguage(supportedLanguages?: readonly string[]) {
  const { settings, updateSettings, inSaveQueue, adoptSaved } = useSettings();
  const latest = useRef(settings);
  useLayoutEffect(() => {
    latest.current = settings;
  }, [settings]);
  const currentEngine = (settings?.current_model_engine ?? "whisper") as SpeechModelEngine;
  const currentModelName = settings?.current_model ?? "";
  const languageValue = settings?.speech_language ?? "en";
  // Empty until the user declares them; the dictation language is always first.
  const spokenLanguages = useMemo(
    () => [languageValue, ...(settings?.spoken_languages ?? []).filter((code) => code !== languageValue)],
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

  /** Runs in the settings save queue, then takes in what the backend saved, so no
   * queued snapshot puts back the model it just switched. What the user changed
   * after asking keeps the newer value; model and engine count as one choice. */
  const runAndAdopt = useCallback(
    async <T,>(work: () => Promise<T>, saved: (result: T) => Partial<ModelKeys>): Promise<T> => {
      const asked = latest.current;
      return (inSaveQueue ?? ((queued: () => Promise<T>) => queued()))(async () => {
        const result = await work();
        const { speech_language, ...model } = saved(result);
        const now = latest.current;
        const keep: Partial<ModelKeys> = {};
        if (speech_language !== undefined && now?.speech_language === asked?.speech_language) {
          keep.speech_language = speech_language;
        }
        const sameModel =
          now?.current_model === asked?.current_model &&
          now?.current_model_engine === asked?.current_model_engine;
        if (model.current_model !== undefined && sameModel) Object.assign(keep, model);
        adoptSaved?.(keep);
        return result;
      });
    },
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
    async (value: string): Promise<EngineSwitch | null> => {
      try {
        return await runAndAdopt(
          () => invoke<EngineSwitch | null>("set_speech_language", { language: value }),
          (change) => ({
            speech_language: value,
            ...(change ? { current_model: change.to.model, current_model_engine: change.to.engine } : {}),
          }),
        );
      } catch (error) {
        log.error("Failed to update spoken language:", error);
        toast.error("Failed to update spoken language");
        return null;
      }
    },
    [runAndAdopt],
  );

  /** The download the user starts from the language notice takes over when it
   * finishes, unless they choose another language or model meanwhile. */
  const awaitDownload = useCallback(
    async (alternative: { engine: SpeechModelEngine; model: string }) => {
      try {
        await (inSaveQueue ?? ((queued: () => Promise<void>) => queued()))(() =>
          invoke<void>("switch_when_downloaded", { engine: alternative.engine, model: alternative.model }),
        );
      } catch (error) {
        log.error("Failed to remember the download for the language:", error);
      }
    },
    [inSaveQueue],
  );

  /** Puts the replaced model back; a reason in the user's words when it can't. */
  const undoEngineSwitch = useCallback(async (): Promise<string | null> => {
    try {
      await runAndAdopt(
        () => invoke<EngineSwitch>("undo_engine_switch"),
        (change) => ({
          speech_language: change.from_language,
          current_model: change.from.model,
          current_model_engine: change.from.engine,
        }),
      );
      return null;
    } catch (error) {
      log.error("Failed to undo the model switch:", error);
      return typeof error === "string" ? error : "Could not undo the model switch.";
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
    awaitDownload,
    undoEngineSwitch,
  };
}
