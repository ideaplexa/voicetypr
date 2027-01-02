import {
  type OnboardingDesktopProps,
  type SourceType,
} from "@/components/onboarding/onboardingTypes";
import { describeSaveError } from "@/components/onboarding/onboardingErrors";
import {
  placeInForce,
  placeToApply,
  type Applied,
  type PlaceOutcome,
} from "@/components/onboarding/placeExits";
import { useOnboardingRemote } from "@/components/onboarding/useOnboardingRemote";
import type { useOfflinePreparation } from "@/components/onboarding/useOfflinePreparation";
import { useSettings } from "@/contexts/SettingsContext";
import { getCloudProviderByModel, isCloudEngine } from "@/lib/cloudProviders";
import { createLogger } from "@/lib/logger";
import { isCloudModel, isLocalModel, type AppSettings } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useMemo, useRef, useState } from "react";
import { toast } from "sonner";

const log = createLogger("onboarding");

type PlacePreparation = ReturnType<typeof useOfflinePreparation>;

const NO_DOWNLOAD_ERRORS: Readonly<Record<string, string>> = Object.freeze({});

export function useOnboardingPlace({
  modelManagement,
  preparation,
  setStepError,
}: {
  modelManagement: OnboardingDesktopProps["modelManagement"];
  preparation: PlacePreparation;
  setStepError: (message: string | null) => void;
}) {
  const { settings, updateSettings, inSaveQueue, adoptSaved } = useSettings();
  const {
    models,
    loadModels,
    modelOrder,
    downloadProgress,
    downloadPhases,
    verifyingModels,
    downloadErrors = NO_DOWNLOAD_ERRORS,
    cancelDownload,
    isLoading,
  } = modelManagement;

  const [sourceType, setSourceType] = useState<SourceType>(() =>
    isCloudEngine(settings?.current_model_engine ?? "") ? "cloud" : "local",
  );
  const sourceChosenByUser = useRef(false);
  const [cloudModelSetup, setCloudModelSetup] = useState<string | null>(null);
  const [isSavingCloudKey, setIsSavingCloudKey] = useState(false);

  const restoreRemoteSource = useCallback(() => {
    if (!sourceChosenByUser.current) setSourceType("remote");
  }, []);
  const remoteRoute = useOnboardingRemote({
    preparation,
    active: sourceType === "remote",
    confirmRemote: () => {
      sourceChosenByUser.current = true;
      preparation.leaveLocal();
      setSourceType("remote");
    },
    restoreRemoteSource,
  });

  const confirmSourceNow = (nextSourceType: SourceType) => {
    sourceChosenByUser.current = true;
    remoteRoute.invalidateSourceChoice();
    if (nextSourceType !== "local") preparation.leaveLocal();
    // A radio click is a draft: it writes nothing and leaves the route to fall back on as it is.
    // A selection still on its way lands as stale and puts that route back (activateRemote).
    setSourceType(nextSourceType);
  };

  const selectedModelName = settings?.current_model || null;
  const selectedModel = selectedModelName ? models[selectedModelName] : null;
  const localModelNames = useMemo(
    () => modelOrder.filter((name) =>
      models[name] && isLocalModel(models[name]) &&
      (models[name].engine !== "tinyasr" || preparation.showTinyAsr)),
    [modelOrder, models, preparation.showTinyAsr],
  );
  const localModels = useMemo(() => {
    const tinyasr = models.tinyasr;
    if (!tinyasr || !preparation.tinyasrSize || tinyasr.size === preparation.tinyasrSize) return models;
    return { ...models, tinyasr: { ...tinyasr, size: preparation.tinyasrSize } };
  }, [models, preparation.tinyasrSize]);
  const cloudModelNames = useMemo(
    () => modelOrder.filter((name) => models[name] && isCloudModel(models[name])),
    [modelOrder, models],
  );
  const activeCloudProvider = cloudModelSetup
    ? getCloudProviderByModel(cloudModelSetup)
    : undefined;
  const isModelReady = useCallback(
    (name: string) => {
      if (name === "tinyasr") {
        return preparation.tinyasrReady && !preparation.tinyasrBusy &&
          !verifyingModels.has(name) && downloadProgress[name] === undefined;
      }
      return models[name]?.downloaded === true &&
        !models[name]?.requires_setup &&
        !verifyingModels.has(name) &&
        downloadProgress[name] === undefined;
    },
    [models, verifyingModels, downloadProgress, preparation.tinyasrReady, preparation.tinyasrBusy],
  );
  const localReady = Boolean(
    sourceType === "local" &&
    selectedModelName &&
    selectedModel &&
    isLocalModel(selectedModel) &&
    settings?.current_model_engine === selectedModel.engine &&
    isModelReady(selectedModelName),
  );
  const cloudReady = Boolean(
    sourceType === "cloud" &&
    selectedModelName &&
    selectedModel &&
    isCloudModel(selectedModel) &&
    isModelReady(selectedModelName),
  );
  const hasDownloadedLocalModel = localModelNames.some((name) => isModelReady(name));
  const remoteReady = sourceType === "remote" && remoteRoute.activeRemoteServerOnline;
  const sourceReady =
    sourceType === "local" ? localReady : sourceType === "cloud" ? cloudReady : remoteReady;

  const selectCloudModel = async (modelName: string) => {
    const info = models[modelName];
    // A cloud provider is known from the app's own list even before the model list reloads.
    const engine = info?.engine ?? getCloudProviderByModel(modelName)?.engine;
    if (!engine) throw new Error("That model is not available");
    sourceChosenByUser.current = true;
    const choice = remoteRoute.nextSourceChoice();
    await remoteRoute.setRoute(null);
    // A source chosen while the route was clearing stays chosen.
    if (choice !== remoteRoute.readSourceChoice()) return;
    remoteRoute.clearActiveRemote();
    setSourceType("cloud");
    await updateSettings({
      current_model: modelName,
      current_model_engine: engine,
    });
  };

  const handleCloudKeySubmit = async (apiKey: string) => {
    if (!activeCloudProvider) return;
    setIsSavingCloudKey(true);
    const choice = remoteRoute.readSourceChoice();
    try {
      await activeCloudProvider.addKey(apiKey);
      await loadModels();
      // A source chosen while the key was saving stays chosen.
      if (choice === remoteRoute.readSourceChoice())
        await selectCloudModel(activeCloudProvider.modelName);
      setCloudModelSetup(null);
      setStepError(null);
      toast.success(`${activeCloudProvider.providerName} connected`);
    } catch (error) {
      log.error(`Connecting a cloud provider failed (${describeSaveError(error).kind})`);
      setStepError(`Voicetypr couldn’t connect ${activeCloudProvider.providerName}.`);
    } finally {
      setIsSavingCloudKey(false);
    }
  };

  /** Continuing accepts the source on screen and applies its place; false when that failed. */
  const continueSource = async () => {
    // Continuing accepts the source on screen, so a saved computer read late never replaces it.
    sourceChosenByUser.current = true;
    remoteRoute.invalidateSourceChoice();
    setSourceType(sourceType);
    // The only exit from Where that writes (placeExits.ts): one native call applies
    // the place and answers with what is in force, failure included.
    const place = placeToApply("continue", sourceType);
    if (place) {
      let outcome: PlaceOutcome | undefined;
      try {
        // In turn with this window's saves: those queued before land first, and any queued
        // meanwhile (a language save) builds its snapshot only after the engine is adopted.
        outcome = await (inSaveQueue ?? ((work) => work()))(async () => {
          const answer = await remoteRoute.applyPlace(place);
          // The engine as the backend saved it, on any outcome, taken without saving again.
          adoptSaved?.({ current_model: answer.model, current_model_engine: answer.engine });
          return answer;
        });
      } catch (error) {
        log.error(`Leaving the source step failed (${describeSaveError(error).kind})`);
      }
      if (outcome) remoteRoute.adoptRoutePeer(outcome.peer);
      if (!outcome || outcome.failed) {
        setStepError(
          outcome?.failed === "stop-cloud"
            ? "Voicetypr couldn’t stop the cloud engine on this Mac."
            : "Voicetypr couldn’t switch dictation away from the other computer.",
        );
        return false;
      }
    }
    setStepError(null);
    return true;
  };

  // Leaving the source steps either way: a remote server stays active only when
  // it is the chosen source, so "this Mac" never sends audio to the network.
  // The backend's route is cleared whatever the screen last loaded, so a late
  // refresh can never leave a network computer active behind "this Mac".
  const leaveSource = async () => {
    if (sourceType === "remote") return;
    await remoteRoute.setRoute(null);
    remoteRoute.clearActiveRemote();
  };

  // What the backend has in force, for placeWrites and the screen after an exit that writes nothing.
  const appliedOf = (
    peer: string | null,
    saved: Pick<AppSettings, "current_model" | "current_model_engine">,
  ): Applied => ({
    known: true,
    peer,
    // A local model that isn't ready runs nothing, so it counts as none.
    engine: isCloudEngine(saved.current_model_engine ?? "")
      ? "cloud"
      : saved.current_model && isModelReady(saved.current_model)
        ? "local"
        : "none",
  });
  const applied: Applied =
    remoteRoute.appliedPeer === undefined || !settings
      ? { known: false }
      : appliedOf(remoteRoute.appliedPeer, settings);
  // Picks not yet sent no longer apply; a key save or peer selection in flight lands as stale.
  const dropPicks = () => {
    remoteRoute.invalidateSourceChoice();
  };
  // A download started here takes over on arrival only when nothing else is in force to replace.
  const somethingInForce = applied.known && (applied.peer !== null || applied.engine !== "none");
  // Skip and Back: drop picks (and a download's takeover of what is in force) and show the
  // place in force, read again so a computer chosen from the tray meanwhile is never missed.
  const restorePlace = async () => {
    dropPicks();
    const live = await invoke<string | null>("get_active_remote_server").catch(() => undefined);
    const peer = live === undefined ? (remoteRoute.appliedPeer ?? null) : (live ?? null);
    if (live !== undefined) {
      // What is in force now is also what a later failed pick falls back to.
      remoteRoute.adoptRoutePeer(peer);
    }
    const now: Applied = settings ? appliedOf(peer, settings) : applied;
    if (now.known && (now.peer !== null || now.engine !== "none")) preparation.leaveLocal();
    const inForce = placeInForce(now);
    if (inForce) setSourceType(inForce);
    return now;
  };

  /** Finish later: picks in flight stop applying, and nothing on screen changes on the way out. */
  const leavePlace = () => {
    dropPicks();
    if (somethingInForce) preparation.leaveLocal();
  };

  const handleGpuToggle = async (checked: boolean) => {
    await updateSettings({ transcription_acceleration: checked ? "auto" : "cpu" });
  };

  const localDownloadProgress = preparation.tinyasrProgress === null
    ? downloadProgress
    : { ...downloadProgress, tinyasr: preparation.tinyasrProgress };
  const localDownloadErrors = preparation.tinyasrProblem
    ? { ...downloadErrors, tinyasr: preparation.tinyasrProblem }
    : downloadErrors;
  const local = {
    localModelNames,
    recommendedModel: preparation.bestMatch,
    preparing: preparation.name,
    language: preparation.language,
    models: localModels,
    downloadProgress: localDownloadProgress,
    downloadPhases,
    verifyingModels,
    downloadErrors: localDownloadErrors,
    currentModel: settings?.current_model,
    isLoading,
    hasDownloadedLocalModel,
    localReady,
    transcriptionAcceleration: settings?.transcription_acceleration,
    onDownload: preparation.download,
    onSelectLocal: (name: string) => {
      confirmSourceNow("local");
      void preparation
        .choose(name)
        .catch(() => toast.error("Could not prepare this model. Try again."));
    },
    onCancelDownload: (name: string) => {
      preparation.forget(name);
      if (name === "tinyasr") preparation.cancelTinyAsr();
      else void cancelDownload(name);
    },
    isModelReady,
    onGpuToggle: (checked: boolean) => {
      void handleGpuToggle(checked);
    },
  };

  // The exact place-facing part of the onboarding flow; the controls below are
  // for the step orchestrator and stay out of the screen-facing object.
  const flow = {
    sourceType,
    sourceReady,
    /** What is in force; an exit other than Continue writes nothing and shows it again (placeExits.ts). */
    applied,
    selectingRemote: remoteRoute.selectingRemote,
    /** A source picked on screen; ignored while a network computer is still being added or selected. */
    confirmSource: (nextSourceType: SourceType) => {
      if (remoteRoute.hasPendingRemoteNow()) return;
      confirmSourceNow(nextSourceType);
    },
    restorePlace,
    leavePlace,
    local,
    cloud: {
      cloudModelNames,
      models,
      currentModel: settings?.current_model,
      isLoading,
      cloudModelSetup,
      isSavingCloudKey,
      isModelReady,
      onSelectCloud: (name: string) => {
        void selectCloudModel(name).catch(() =>
          toast.error("Couldn’t switch to that provider. Try again."),
        );
      },
      onSetCloudModelSetup: setCloudModelSetup,
      onCloudKeySubmit: (apiKey: string) => {
        void handleCloudKeySubmit(apiKey);
      },
    },
    remote: remoteRoute.remote,
  };

  return {
    flow,
    sourceRestored: remoteRoute.sourceRestored,
    hasPendingRemoteNow: remoteRoute.hasPendingRemoteNow,
    continueSource,
    leaveSource,
    dropPicks,
  };
}
