import { useSettings } from "@/contexts/SettingsContext";
import type { LanguageChoice, PendingLanguage, UndoOutcome } from "@/lib/engine-switch";
import type { AppSettings, SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useLayoutEffect, useMemo, useRef } from "react";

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
  // In Automatic the ticked languages are all of them, with no dictation language to lead.
  const spokenLanguages = useMemo(() => {
    const declared = (settings?.spoken_languages ?? []).filter((code) => code !== "auto");
    if (languageValue === "auto") return declared;
    return [languageValue, ...declared.filter((code) => code !== languageValue)];
  }, [settings?.spoken_languages, languageValue]);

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
      await updateSettings({ speech_language: value }, { publishAfterSave: true });
    },
    [updateSettings],
  );

  /** On a local model: the backend may switch to a downloaded model that does the language. */
  const chooseLanguageOnDevice = useCallback(
    (value: string) => runAndAdopt(
      () => invoke<LanguageChoice>("set_speech_language", { language: value }),
      (result) => result.status === "saved" ? {
        speech_language: result.language,
        ...(result.change ? { current_model: result.change.to.model, current_model_engine: result.change.to.engine } : {}),
      } : {},
    ),
    [runAndAdopt],
  );

  /** The download the user starts from the language notice takes over when it
   * finishes, unless they choose another language or model meanwhile. */
  const awaitDownload = useCallback(
    (download: NonNullable<PendingLanguage["download"]>, request?: PendingLanguage) =>
      (inSaveQueue ?? ((queued: () => Promise<boolean>) => queued()))(() =>
        invoke<boolean>("switch_when_downloaded", { engine: download.engine, model: download.model, ...(request ? { id: request.id } : {}) }),
      ),
    [inSaveQueue],
  );

  /** Puts the replaced model back; a reason in the user's words when it can't. */
  const undoEngineSwitch = useCallback(() => runAndAdopt(
    () => invoke<UndoOutcome>("undo_engine_switch"),
    (result) => result.status === "restored" ? {
      speech_language: result.change.from_language,
      current_model: result.change.from.model,
      current_model_engine: result.change.from.engine,
    } : {},
  ), [runAndAdopt]);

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
