import { languages } from "@/components/languages";
import { useSettings } from "@/contexts/SettingsContext";
import type { OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import { useTinyAsrPacks, type Pack } from "@/components/sections/models/useTinyAsrPacks";
import type { SwitchSource } from "@/lib/engine-switch";
import { isLocalModel, type AppSettings, type ModelInfo } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";

export function supportsSpokenLanguage(model: ModelInfo, language: string): boolean {
  // TinyASR covers only the languages of the packs installed on this machine.
  if (model.engine === "tinyasr") {
    return language === "auto" || Boolean(model.supported_languages?.includes(language));
  }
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
  const tinyasrModel = management.models["tinyasr"];
  const tinyasr = useTinyAsrPacks(Boolean(tinyasrModel), management.loadModels);
  const packRun = useRef(0);
  const [routerRecommendation, setRouterRecommendation] = useState<{
    key: string;
    source: SwitchSource | null;
  } | null>(null);
  const recommendationKey = settings
    ? JSON.stringify([language, settings.spoken_languages ?? [], settings.transcription_acceleration])
    : null;
  useEffect(() => {
    if (!tinyasrModel || recommendationKey === null) return;
    let active = true;
    void Promise.resolve()
      .then(() => invoke<SwitchSource | null>("get_model_recommendation"))
      .then((source) => {
        if (active) setRouterRecommendation({ key: recommendationKey, source: source ?? null });
      })
      .catch(() => {
        if (active) setRouterRecommendation({ key: recommendationKey, source: null });
      });
    return () => {
      active = false;
    };
  }, [tinyasrModel, recommendationKey]);
  const recommendation =
    routerRecommendation?.key === recommendationKey ? routerRecommendation.source : null;
  const tinyasrRecommended = recommendation?.engine === "tinyasr" && Boolean(tinyasrModel);
  const tinyasrPacks = tinyasrRecommended
    ? recommendation?.packs?.length
      ? recommendation.packs
      : recommendation?.model
        ? [recommendation.model]
        : []
    : [];
  const neededPacks = tinyasrPacks
    .map((id) => tinyasr.packs.find((pack) => pack.id === id))
    .filter((pack): pack is Pack => Boolean(pack));
  const tinyasrReady =
    tinyasr.loaded &&
    (tinyasrPacks.length > 0
      ? tinyasrPacks.every(
          (id) => tinyasr.packs.find((pack) => pack.id === id)?.installed === true,
        )
      : Boolean(tinyasrModel?.downloaded && supportsSpokenLanguage(tinyasrModel, language)));
  const tinyasrBusy = Boolean(tinyasr.busy);
  const tinyasrTotal = neededPacks.reduce(
    (sum, pack) => sum + (pack.installed ? pack.diskBytes : pack.downloadBytes),
    0,
  );
  const tinyasrDone = neededPacks.reduce(
    (sum, pack) => sum + (pack.installed ? pack.diskBytes : 0),
    0,
  );
  const activePack = tinyasr.busy?.download
    ? neededPacks.find((pack) => pack.id === tinyasr.busy?.id)
    : undefined;
  const tinyasrProgress = tinyasr.busy?.download
    ? tinyasrTotal > 0
      ? Math.min(
          100,
          Math.round(
            ((tinyasrDone +
              (activePack
                ? (activePack.downloadBytes * (tinyasr.busy.percent ?? 0)) / 100
                : 0)) /
              tinyasrTotal) *
              100,
          ),
        )
      : tinyasr.busy.percent
    : null;
  const tinyasrSize = tinyasrTotal || tinyasrModel?.size || 0;
  const tinyasrProblem = tinyasr.problem || null;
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

  const supports = (model: ModelInfo, lang: string) =>
    model.engine === "tinyasr"
      ? tinyasrRecommended || supportsSpokenLanguage(model, lang)
      : supportsSpokenLanguage(model, lang);
  const compatible = management.modelOrder.filter((name) => {
    const model = management.models[name];
    if (!model || !isLocalModel(model)) return false;
    return tinyasrRecommended ? model.engine === "tinyasr" : supports(model, language);
  });
  const selected = settings?.current_model;
  // The best match for the language, shown as "Recommended"; an already
  // selected compatible model still wins for what Continue prepares.
  const bestMatch = tinyasrRecommended ? "tinyasr" : bestRecommended(management, language);
  const recommended = (selected && compatible.includes(selected) ? selected : undefined) ?? bestMatch ?? compatible[0];
  const name = target ?? recommended;
  const model = name ? management.models[name] : undefined;
  const downloading = (modelName: string) =>
    modelName === "tinyasr"
      ? tinyasrBusy
      : management.downloadProgress[modelName] !== undefined || management.verifyingModels.has(modelName);
  const ready = Boolean(name && model &&
    (model.engine === "tinyasr" ? tinyasrReady : model.downloaded) && !model.requires_setup &&
    !management.verifyingModels.has(name) && !downloading(name) &&
    settings?.current_model === name && settings?.current_model_engine === model.engine);

  const prepare = async (modelName: string) => {
    const info = management.models[modelName];
    if (!info) return;
    if (info.engine === "tinyasr" && tinyasrBusy) return;
    if (!supports(info, language)) {
      if (info.downloaded) toast.error("Choose a model that supports your language.");
      else setWarningModel(modelName);
      return;
    }
    setTarget(modelName);
    // A model that still has to download leaves a working one in use until it is ready.
    const current = selected ? management.models[selected] : undefined;
    const modelIsReady = info.engine === "tinyasr"
      ? tinyasrReady
      : Boolean(info.downloaded && !info.requires_setup);
    const keepCurrent = !modelIsReady && selected !== modelName && Boolean(current && isLocalModel(current) && current.downloaded && !current.requires_setup);
    if (!keepCurrent) await updateSettings({ current_model: modelName, current_model_engine: info.engine });
    if (info.engine === "tinyasr") {
      const run = packRun.current;
      for (const id of tinyasrPacks) {
        if (run !== packRun.current) return;
        if (!tinyasr.packs.find((pack) => pack.id === id)?.installed) {
          const done = await tinyasr.change(id, true);
          if (!done || run !== packRun.current) return;
        }
      }
      return;
    }
    if (!info.downloaded && !downloading(modelName)) await management.downloadModel(modelName);
  };

  // The chosen model takes over once its download has been checked.
  const targetInfo = target ? management.models[target] : undefined;
  const targetReady = Boolean(targetInfo && (targetInfo.engine === "tinyasr" ? tinyasrReady : targetInfo.downloaded && !targetInfo.requires_setup));
  const targetArrived = Boolean(target && targetReady &&
    !management.verifyingModels.has(target) && !downloading(target) && selected !== target);
  useEffect(() => {
    if (!targetArrived || !target || !targetInfo) return;
    void updateSettings({ current_model: target, current_model_engine: targetInfo.engine }).catch(() => {
      toast.error("Could not switch to the downloaded model. Pick it again.");
    });
  }, [targetArrived, target, targetInfo, updateSettings]);

  return {
    language, savingLanguage, recommended, bestMatch, name, model, ready, warningModel,
    showTinyAsr: Boolean(tinyasrModel) && (tinyasrRecommended || settings?.current_model_engine === "tinyasr"),
    tinyasrReady, tinyasrBusy, tinyasrProgress, tinyasrSize, tinyasrProblem,
    cancelTinyAsr: () => {
      packRun.current += 1;
      tinyasr.cancel();
    },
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
      packRun.current += 1;
      // A download already running is kept only when it can write the new language down.
      const stopped = name && name !== "tinyasr" && downloading(name) && !supportsSpokenLanguage(management.models[name], value) ? name : null;
      try {
        await updateSettings({ speech_language: value, ...patch });
        if (tinyasrBusy || name === "tinyasr") tinyasr.cancel();
        localStorage.setItem(LANGUAGE_CHOSEN, value);
        if (!name || stopped || name === "tinyasr" || !downloading(name)) setTarget(null);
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
      const modelIsReady = info ? (info.engine === "tinyasr" ? tinyasrReady : info.downloaded) : false;
      if (!info || modelIsReady || !supports(info, language)) return prepare(modelName);
      setTarget(modelName);
    },
    download: (modelName: string) => {
      const info = management.models[modelName];
      if (info && !supports(info, language)) setWarningModel(modelName);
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
      if (warningModel && warningModel !== "tinyasr") void management.downloadModel(warningModel);
      setWarningModel(null);
    },
  };
}
