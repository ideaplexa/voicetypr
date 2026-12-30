import { useTauriEvent } from "@/hooks/useTauriEvent";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import type { EnhancementOptions, EnhancementPreset } from "@/types/ai";
import { fromBackendOptions, toBackendOptions } from "@/types/ai";
import type { AppSettings } from "@/types";
import { useWritingSettings } from "@/state/writingSettings";
import { getErrorMessage } from "@/utils/error";
import { createLogger } from "@/lib/logger";

const log = createLogger("enhancements");

export interface UsePolishSectionSettingsOptions {
  settings: AppSettings | null;
  updateSettings: (updates: Partial<AppSettings>) => Promise<void>;
}

export function usePolishSectionSettings({
  settings,
  updateSettings,
}: UsePolishSectionSettingsOptions) {
  const [enhancementOptions, setOptions] = useState<{
    preset: EnhancementPreset;
  }>({
    preset: "PersonalDictation",
  });
  // The style stays the user's while Polish is off, so the picker keeps showing it.
  const [chosenStyle, setChosenStyle] = useState<EnhancementPreset | null>(null);
  const setEnhancementOptions = useCallback((next: { preset: EnhancementPreset }) => {
    setOptions(next);
    if (next.preset !== "PersonalDictation") setChosenStyle(next.preset);
  }, []);
  const writingSettings = useWritingSettings((state) => state.settings);
  const loadWritingSettings = useWritingSettings((state) => state.load);
  const handleWritingSettingsChange = useWritingSettings((state) => state.update);
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  const enhancementSaveGeneration = useRef(0);

  const loadEnhancementOptions = async (aiEnabled: boolean, signal?: AbortSignal) => {
    try {
      const options = await invoke<EnhancementOptions>("get_enhancement_options");
      if (signal?.aborted) return;
      setEnhancementOptions(fromBackendOptions(options, aiEnabled));
    } catch (error) {
      if (signal?.aborted) return;
      log.error("Failed to load Polish options:", error);
    }
  };

  const persistEnhancementOptions = async (nextOptions: { preset: EnhancementPreset }) => {
    const rollbackOptions = enhancementOptions;
    const generationAtEnqueue = enhancementSaveGeneration.current + 1;
    enhancementSaveGeneration.current = generationAtEnqueue;
    setEnhancementOptions(nextOptions);
    try {
      await invoke("update_enhancement_options", {
        options: toBackendOptions(nextOptions),
      });
    } catch (error) {
      if (enhancementSaveGeneration.current === generationAtEnqueue) {
        setEnhancementOptions(rollbackOptions);
      }
      const message = getErrorMessage(error, "Failed to save Polish settings");
      toast.error(message);
    }
  };

  const handleFinalTextLanguageChange = async (value: string) => {
    if (!settings) return;
    const nextTask = value === "en" ? "translate_to_english" : "transcribe";
    try {
      await updateSettings({
        final_text_language: value,
        transcription_task: nextTask,
      });
    } catch (error) {
      const message = getErrorMessage(error, "Failed to save final text language");
      toast.error(message);
    }
  };

  const loadEnhancementOptionsRef = useRef(loadEnhancementOptions);
  const loadWritingSettingsRef = useRef(loadWritingSettings);
  const updateSettingsRef = useRef(updateSettings);
  useEffect(() => {
    loadEnhancementOptionsRef.current = loadEnhancementOptions;
    loadWritingSettingsRef.current = loadWritingSettings;
    updateSettingsRef.current = updateSettings;
  });

  useTauriEvent("polish-options-changed", () => { void loadEnhancementOptionsRef.current(true); });

  // Turning Polish on already saved its style (Clean, or the onboarding pick).
  const handlePolishEnabled = useCallback(async () => {
    await loadEnhancementOptionsRef.current(true);
  }, []);

  const handleEnabledModelSelected = useCallback(async () => {
    await loadEnhancementOptionsRef.current(true);
  }, []);

  // Turning Polish off changes nothing else: its style and language stay saved.
  const handlePolishToggled = useCallback(async (enabled: boolean) => {
    if (enabled) await loadEnhancementOptionsRef.current(true);
  }, []);

  const handleActiveProviderCleared = useCallback(async () => {
    setEnhancementOptions({ preset: "PersonalDictation" });
    setChosenStyle(null);
    try {
      await updateSettingsRef.current({
        final_text_language: "same_as_transcript",
        transcription_task: "transcribe",
      });
    } catch (error) {
      log.error("Failed to refresh language settings after API key removal:", error);
    }
  }, [setEnhancementOptions]);

  return {
    enhancementOptions,
    chosenStyle,
    writingSettings,
    settingsLoaded,
    setSettingsLoaded,
    persistEnhancementOptions,
    handleWritingSettingsChange,
    handleFinalTextLanguageChange,
    handlePolishEnabled,
    handleEnabledModelSelected,
    handlePolishToggled,
    handleActiveProviderCleared,
    loadEnhancementOptionsRef,
    loadWritingSettingsRef,
  };
}
