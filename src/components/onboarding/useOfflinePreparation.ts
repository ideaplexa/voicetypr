import { languages } from "@/components/languages";
import { useSettings } from "@/contexts/SettingsContext";
import type { OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import { isLocalModel, type AppSettings, type ModelInfo } from "@/types";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";

export function supportsSpokenLanguage(model: ModelInfo, language: string): boolean {
  // TinyASR needs the pack picker in Transcription, not the single-file downloader.
  if (model.engine === "tinyasr") return false;
  if (model.supported_languages?.length) {
    return language === "auto"
      ? model.supported_languages.length > 1
      : model.supported_languages.includes(language);
  }
  if (model.engine === "whisper") return !/\.en$/i.test(model.name) || language === "en";
  // Without explicit capabilities, do not recommend an unknown local engine.
  return language === "en";
}

export function suggestedSpeechLanguage(saved: string | undefined, locales: readonly string[]): string {
  if (saved && saved !== "en") return saved;
  for (const locale of locales) {
    const code = locale.toLowerCase().split(/[-_]/)[0];
    if (languages.some((language) => language.value === code)) return code;
  }
  return "en";
}

const LANGUAGE_CHOSEN = "onboarding-language-chosen";

function bestRecommended(management: OnboardingDesktopProps["modelManagement"], language: string): string | undefined {
  return management.modelOrder
    .map((name) => management.models[name])
    .filter((model) => model && isLocalModel(model) && model.recommended && supportsSpokenLanguage(model, language))
    .sort(
      (a, b) =>
        (b.accuracy_score ?? 0) - (a.accuracy_score ?? 0) ||
        (b.speed_score ?? 0) - (a.speed_score ?? 0),
    )[0]?.name;
}

function languageModelPatch(
  management: OnboardingDesktopProps["modelManagement"],
  current: string | undefined,
  language: string,
): Partial<Pick<AppSettings, "current_model" | "current_model_engine">> {
  const selected = current ? management.models[current] : undefined;
  if (selected && (!isLocalModel(selected) || supportsSpokenLanguage(selected, language))) return {};
  const compatible = management.modelOrder.filter((name) => {
    const model = management.models[name];
    return model && isLocalModel(model) && supportsSpokenLanguage(model, language);
  });
  const name = bestRecommended(management, language) ?? compatible[0];
  return name ? { current_model: name, current_model_engine: management.models[name].engine } : {};
}

export function useOfflinePreparation(management: OnboardingDesktopProps["modelManagement"]) {
  const { settings, updateSettings } = useSettings();
  const initialized = useRef(false);
  const [savingLanguage, setSavingLanguage] = useState(false);
  const savingLanguageRef = useRef(false);
  const [target, setTarget] = useState<string | null>(null);
  // The language the user picked; the saved one can be narrowed by the source active at the time.
  const picked = useRef<string | null>(null);
  const [warning, setWarning] = useState<{ model: string; language: string } | null>(null);
  const language = settings?.speech_language ?? "en";
  // A warning belongs to the language it was raised for.
  const warningModel = warning?.language === language ? warning.model : null;
  const setWarningModel = (model: string | null) => setWarning(model ? { model, language } : null);
  useEffect(() => {
    if (!settings || initialized.current || management.isLoading) return;
    initialized.current = true;
    // Remember explicit English as well: it is indistinguishable from the backend default.
    const chosen = localStorage.getItem(LANGUAGE_CHOSEN);
    if (chosen) {
      if (languages.some((option) => option.value === chosen)) picked.current ??= chosen;
      return;
    }
    const suggestion = suggestedSpeechLanguage(settings.speech_language, navigator.languages);
    picked.current ??= suggestion;
    if (suggestion === language) return;
    void updateSettings({ speech_language: suggestion, ...languageModelPatch(management, settings.current_model, suggestion) }).catch(() => {
      toast.error("Could not save your language. Try again.");
    });
  }, [settings, language, updateSettings, management]);

  const compatible = management.modelOrder.filter((name) => {
    const model = management.models[name];
    return model && isLocalModel(model) && supportsSpokenLanguage(model, language);
  });
  const selected = settings?.current_model;
  // The best match for the language, shown as "Recommended"; an already
  // selected compatible model still wins for what Continue prepares.
  const bestMatch = bestRecommended(management, language);
  const recommended = (selected && compatible.includes(selected) ? selected : undefined) ?? bestMatch ?? compatible[0];
  const name = target ?? recommended;
  const model = name ? management.models[name] : undefined;
  const ready = Boolean(model?.downloaded && !model.requires_setup && name &&
    !management.verifyingModels.has(name) && settings?.current_model === name &&
    settings?.current_model_engine === model.engine);

  const downloading = (modelName: string) =>
    management.downloadProgress[modelName] !== undefined || management.verifyingModels.has(modelName);

  const prepare = async (modelName: string) => {
    const info = management.models[modelName];
    if (!info) return;
    if (!supportsSpokenLanguage(info, language)) {
      if (info.downloaded) toast.error("Choose a model that supports your language.");
      else setWarningModel(modelName);
      return;
    }
    setTarget(modelName);
    // A model that still has to download leaves a working one in use until it is ready.
    const current = selected ? management.models[selected] : undefined;
    const keepCurrent = !info.downloaded && selected !== modelName && Boolean(current && isLocalModel(current) && current.downloaded && !current.requires_setup);
    if (!keepCurrent) await updateSettings({ current_model: modelName, current_model_engine: info.engine });
    if (!info.downloaded && !downloading(modelName)) await management.downloadModel(modelName);
  };

  // The chosen model takes over once its download has been checked.
  const targetInfo = target ? management.models[target] : undefined;
  const targetArrived = Boolean(target && targetInfo?.downloaded && !targetInfo.requires_setup &&
    !management.verifyingModels.has(target) && selected !== target);
  useEffect(() => {
    if (!targetArrived || !target || !targetInfo) return;
    void updateSettings({ current_model: target, current_model_engine: targetInfo.engine }).catch(() => {
      toast.error("Could not switch to the downloaded model. Pick it again.");
    });
  }, [targetArrived, target, targetInfo, updateSettings]);

  return {
    language, savingLanguage, recommended, bestMatch, name, model, ready, warningModel,
    /** Resolves to whether the language was saved; the step shows why when it wasn't. */
    changeLanguage: async (value: string) => {
      // One save at a time, so a later pick can never be overtaken by an earlier one.
      if (savingLanguageRef.current) return true;
      savingLanguageRef.current = true;
      setSavingLanguage(true);
      // Set before the save, so a peer activation landing meanwhile replays this pick, not the last one.
      const previous = picked.current;
      picked.current = value;
      const patch = languageModelPatch(management, settings?.current_model, value);
      // A download already running is kept only when it can write the new language down.
      const stopped = name && downloading(name) && !supportsSpokenLanguage(management.models[name], value) ? name : null;
      try {
        await updateSettings({ speech_language: value, ...patch });
        localStorage.setItem(LANGUAGE_CHOSEN, value);
        if (!name || stopped || !downloading(name)) setTarget(null);
        setWarningModel(null);
        if (stopped) {
          // Stopped before the next one starts, so two large models never download at once.
          await management.cancelDownload(stopped);
          const next = patch.current_model ?? settings?.current_model;
          const replacement = next ? management.models[next] : undefined;
          // The user asked for a download for their language, so its replacement needs no second yes.
          if (next && replacement && isLocalModel(replacement) && !replacement.downloaded && !downloading(next)) {
            void management.downloadModel(next);
          }
        }
        return true;
      } catch {
        if (picked.current === value) picked.current = previous;
        return false;
      } finally {
        savingLanguageRef.current = false;
        setSavingLanguage(false);
      }
    },
    prepare,
    /** Picks a model without downloading it: that starts only from Download or Continue. */
    choose: async (modelName: string) => {
      const info = management.models[modelName];
      if (!info || info.downloaded || !supportsSpokenLanguage(info, language)) return prepare(modelName);
      setTarget(modelName);
    },
    download: (modelName: string) => {
      const info = management.models[modelName];
      if (info && !supportsSpokenLanguage(info, language)) setWarningModel(modelName);
      else void prepare(modelName).catch(() => toast.error("Could not prepare offline dictation. Try again."));
    },
    /** A cancelled download stops being the model later steps wait for. */
    forget: (modelName: string) => setTarget((current) => (current === modelName ? null : current)),
    /** Another computer just became the source: save the picked language again, checked against it. */
    reapplyLanguage: async () => {
      if (picked.current) await updateSettings({ speech_language: picked.current });
    },
    /** Leaving this computer as the source: a download finishing later must not take over. */
    leaveLocal: () => setTarget(null),
    dismissWarning: () => setWarningModel(null),
    confirmDownload: () => {
      if (warningModel) void management.downloadModel(warningModel);
      setWarningModel(null);
    },
  };
}
