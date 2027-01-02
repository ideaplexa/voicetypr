import { useTauriEvent } from "@/hooks/useTauriEvent";
import { invoke } from "@tauri-apps/api/core";
import { SettingsPage } from "@/components/settings/settings-ui";
import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { localModelMaker } from "@/lib/localModelMaker";
import { TranscriptionHeader } from "./models/TranscriptionHeader";
import { useSettings } from "@/contexts/SettingsContext";
import { isMacOS } from "@/lib/platform";
import { isCloudModel, isLocalModel, type ModelSuccessor } from "@/types";
import { friendlyModelError } from "@/lib/friendlyErrors";
import { getModelDisplayName, humanizeModelId } from "@/lib/model-display";
import { isCloudEngine, resolveCloudModelLabel } from "@/lib/cloudProviders";
import { AlertCircle } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/settings/SettingsButton";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { ChevronDown } from "lucide-react";
import { getErrorMessage } from "@/utils/error";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  useModelDownloadProgress,
  useOptionalModelManagementContext,
} from "@/contexts/ModelManagementContext";
import { ActiveSourceCard, type ActiveSourceStatus } from "./models/ActiveSourceCard";
import { cloudCapabilityLabel } from "./models/cloudCapabilities";
import { CloudApiKeyModal, CloudProvidersPanel } from "./models/CloudProvidersBlock";
import { usePackRun, useTinyAsrPacks } from "@/components/sections/models/useTinyAsrPacks";
import { LocalModelsPanel } from "./models/LocalModelsPanel";
import { localModelSize } from "@/components/sections/models/LocalModelsList";
import { AutomaticLanguageNotices, LanguageNoticeCard, pendingLanguageNotice, type ModelLanguageNotice } from "@/components/sections/models/LanguageNotices";
import { languageReadinessRows } from "@/components/sections/models/languageReadiness";
import { useAutomaticLanguage } from "@/components/sections/models/useAutomaticLanguage";
import { ModelOptions } from "./models/ModelOptions";
import { ModelsSourcesHeader } from "./models/ModelsSourcesHeader";
import { RealtimeWordsRow } from "./models/RealtimeWordsRow";
import { RemoteServersBlock } from "./models/RemoteServersBlock";
import { SourceTabs } from "./models/SourceTabs";
import { WhisperSpeedCard } from "./models/WhisperSpeedCard";
import { TranscriptionPerformanceCard } from "./recording/TranscriptionPerformanceCard";
import type { ModelsSectionProps, SourceFilter } from "./models/types";
import { useCloudProviders } from "./models/useCloudProviders";
import { useModelLoading } from "./models/useModelLoading";
import { blockedNotice, useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { useRemoteServers } from "./models/useRemoteServers";
import { useSpokenLanguage } from "./models/useSpokenLanguage";
import { languageNotice, useLanguageStatus } from "@/lib/language-status";
import { engineSwitchNotice, languageName, machineName, useEngineSwitch, type EngineSwitch } from "@/lib/engine-switch";
import { useLanguageRecommendations } from "@/components/sections/models/useLanguageRecommendations";

export function ModelsSection({
  sourceFilter: controlledSourceFilter,
  onSourceFilterChange,
  models,
  downloadProgress,
  downloadPhases = {},
  verifyingModels,
  currentModel,
  downloadErrors = {},
  isLoading = false,
  onDownload,
  onDelete,
  onCancelDownload,
  onRepair,
  onSelect,
  refreshModels,
}: ModelsSectionProps) {
  const { refreshSettings, settings } = useSettings();
  const modelManagementContext = useOptionalModelManagementContext();
  const modelsByName = useMemo(() => Object.fromEntries(models), [models]);
  const tinyasr = useTinyAsrPacks(Boolean(modelsByName.tinyasr), refreshModels);
  const selectedModel = currentModel ? modelsByName[currentModel] : undefined;
  const { policy, loaded: policyLoaded } = useEnterprisePolicy();
  const remotes = useRemoteServers({
    networkSharingBlocked: policy.disable_network_sharing,
  });
  const activeModel = remotes.sourceChoiceRequired ? undefined : currentModel;
  const language = useSpokenLanguage(selectedModel?.supported_languages ?? undefined);
  const languageStatus = useLanguageStatus();
  const automatic = useAutomaticLanguage({
    spokenLanguages: language.spokenLanguages,
    languageValue: language.languageValue,
    updateSettings: language.updateSettings,
    onProblem: showLanguageProblem,
  });
  const engineSwitch = useEngineSwitch();
  const [undoProblem, setUndoProblem] = useState<{ status: "removed" | "changed"; from: EngineSwitch["from"] } | null>(null);
  const [selectProblem, setSelectProblem] = useState<{
    model: string;
    reason: string;
    load?: boolean;
  } | null>(null);
  const [languageProblem, setLanguageProblem] = useState<{ title: string; reason: string } | null>(null);
  const { pending, recommendation, refreshPending } = useLanguageRecommendations(language.settings, language.spokenLanguages);
  const [pendingSelect, setPendingSelect] = useState<string | null>(null);
  const [pendingSuccessor, setPendingSuccessor] = useState<{
    expectedCurrent: string | null;
    to: string;
  } | null>(null);
  const modelLoading = useModelLoading((model, reason) => {
    if (model === currentModel) setSelectProblem({ model, reason: friendlyModelError(reason), load: true });
  });
  const cloud = useCloudProviders({
    onSelect: select,
    refreshModels,
    clearActiveRemote: remotes.clearActiveRemote,
  });
  const trackedSource: SourceFilter = remotes.activeRemoteServer
    ? "remote"
    : selectedModel && isCloudModel(selectedModel)
      ? "cloud"
      : "local";
  const modelLabel = (name: string) => getModelDisplayName(name, modelsByName) || humanizeModelId(name);
  useTauriEvent<{ model: string; reason: string }>("engine-switch-save-failed", ({ model, reason }) => {
    setLanguageProblem({ title: `Couldn't switch to ${modelLabel(model)}`, reason: friendlyModelError(reason, "The change wasn't saved.") });
  });
  const cloudBlocked = policy.disable_cloud_stt ? blockedNotice(policy) : undefined;
  // The saved source is one the policy refuses: it is neither ready nor in use.
  const sourceBlocked =
    !remotes.sourceChoiceRequired &&
    (trackedSource === "cloud"
      ? policy.disable_cloud_stt
      : trackedSource === "remote" && policy.disable_network_sharing);
  const shownSource: SourceFilter = sourceBlocked ? "local" : trackedSource;
  const [localSourceFilter, setLocalSourceFilter] = useState<SourceFilter>(shownSource);
  const sourceFilter = controlledSourceFilter ?? localSourceFilter;
  const setSourceFilter = onSourceFilterChange ?? setLocalSourceFilter;
  const lastShownSource = useRef(shownSource);
  useEffect(() => {
    if (shownSource !== lastShownSource.current) {
      lastShownSource.current = shownSource;
      setSourceFilter(shownSource);
    }
  }, [shownSource, setSourceFilter]);
  const { discoverRemoteServers } = remotes;
  useEffect(() => {
    // LAN discovery runs only on the remote tab, and only once policy permits it.
    if (sourceFilter === "remote" && policyLoaded && !policy.disable_network_sharing) {
      void discoverRemoteServers();
    }
  }, [sourceFilter, discoverRemoteServers, policyLoaded, policy.disable_network_sharing]);
  useTauriEvent<{ model: string; engine: string }>("model-changed", () => {
    void remotes.fetchActiveRemoteServer();
    void remotes.fetchRemoteServers();
    void refreshSettings();
  });
  // A successor download is verified before this event fires; only then does
  // the old leaving-soon model give way, and only if the selection is unchanged.
  useTauriEvent<{ model: string; refreshOnly?: boolean }>("model-downloaded", (payload) => {
    if (payload.refreshOnly) return;
    if (!pendingSuccessor || pendingSuccessor.to !== payload.model) return;
    setPendingSuccessor(null);
    if ((currentModel ?? null) === pendingSuccessor.expectedCurrent) {
      selectModel(payload.model);
    }
  });
  useTauriEvent<{ model: string }>("download-error", ({ model }) => {
    setPendingSuccessor((pending) => (pending && pending.to === model ? null : pending));
  });
  useTauriEvent<{ model: string }>("download-cancelled", ({ model }) => {
    setPendingSuccessor((pending) => (pending && pending.to === model ? null : pending));
  });

  const local = useMemo(
    () =>
      models
        .filter(([, model]) => isLocalModel(model))
        .sort(([a], [b]) => Number(b === currentModel) - Number(a === currentModel)),
    [models, currentModel],
  );
  const providers = useMemo(
    () =>
      models
        .filter(([, model]) => isCloudModel(model))
        .sort(([a], [b]) => Number(b === currentModel) - Number(a === currentModel)),
    [models, currentModel],
  );

  const activeServer = remotes.activeRemoteServer
    ? remotes.remoteServers.find((item) => item.id === remotes.activeRemoteServer)
    : undefined;
  const activeSourceName = remotes.activeRemoteServer
    ? activeServer?.name || getModelDisplayName(activeServer?.model) || "Another computer"
    : selectedModel && isCloudModel(selectedModel)
      ? resolveCloudModelLabel(selectedModel) ||
        getModelDisplayName(currentModel, modelsByName) ||
        "Cloud"
      : getModelDisplayName(currentModel, modelsByName) ||
        (currentModel ? humanizeModelId(currentModel) : "No model selected");
  const readiness = languageReadinessRows({
    spokenLanguages: language.spokenLanguages,
    currentModel,
    selectedModel,
    modelsByName,
    languageStatus,
    tinyasr,
    remote: remotes.activeRemoteServer
      ? { label: activeSourceName, ready: activeServer?.status === "Online" }
      : undefined,
  });
  const loadingModel = pendingSelect ?? modelLoading.loading;
  const localInUse = !remotes.activeRemoteServer && trackedSource === "local" && currentModel;
  const missingTinyPack = localInUse && selectedModel?.engine === "tinyasr" &&
    language.languageValue !== "auto" &&
    !selectedModel.supported_languages?.includes(language.languageValue);
  const currentLoad =
    localInUse && loadingModel === currentModel
      ? "loading"
      : missingTinyPack || (localInUse && modelLoading.failed === currentModel)
        ? "failed"
        : "ready";
  const familyLabels: Record<SourceFilter, string> = {
    local: `On this ${machineName()}`,
    cloud: "Cloud",
    remote: "Another computer",
  };
  const activeSourceFamily = familyLabels[trackedSource];
  // On a local model every language is offered: picking one this model can't do
  // switches to a downloaded model that can (with Undo), or offers the download.
  const onDevice =
    !remotes.activeRemoteServer &&
    (language.currentEngine === "whisper" ||
      language.currentEngine === "parakeet" ||
      language.currentEngine === "tinyasr");
  const pickerLanguages = onDevice ? undefined : (languageStatus?.supported ?? language.supportedLanguages);
  const held = onDevice && pending?.from.model === currentModel && pending?.from.engine === language.currentEngine && pending.from_language === language.languageValue ? pending : null;
  const heldDownloadProgress = useModelDownloadProgress(held?.download?.model, downloadProgress);
  const currentDownloadProgress = (modelName: string) =>
    downloadProgress !== undefined
      ? downloadProgress[modelName]
      : modelManagementContext?.progressStore.get()[modelName];
  const activeCloudHold = useRef<number | undefined>(undefined);
  const packRun = usePackRun();
  const cloudNoticeId = held?.guidance === "cloud" ? held.id : undefined;
  useEffect(() => {
    const activeId = sourceFilter === "local" ? cloudNoticeId : undefined;
    activeCloudHold.current = activeId;
    if (activeId === undefined) return;
    return () => {
      activeCloudHold.current = undefined;
      queueMicrotask(() => {
        if (activeCloudHold.current !== activeId) {
          void invoke("dismiss_pending_language", { id: activeId }).catch(() => undefined);
        }
      });
    };
  }, [cloudNoticeId, sourceFilter]);
  const shownSwitch =
    engineSwitch.change && onDevice && engineSwitch.change.to.model === currentModel && engineSwitch.change.language === language.languageValue
      ? engineSwitch.change
      : null;
  const dismiss = { label: "Got it", secondary: true, run: () => { setUndoProblem(null); engineSwitch.dismiss(); } };
  async function startRecommendedDownload(target: { engine: string; model: string; packs?: string[] }) {
    if (target.engine === "tinyasr") {
      if (tinyasr.busy) return;
      const run = packRun.start();
      const packs = target.packs?.length ? target.packs : [target.model];
      for (const id of packs) {
        if (run !== packRun.current()) return;
        if (!tinyasr.packs.find((pack) => pack.id === id)?.installed) {
          const done = await tinyasr.change(id, true);
          if (!done || run !== packRun.current()) return;
        }
      }
      return;
    }
    if (currentDownloadProgress(target.model) === undefined && !verifyingModels.has(target.model)) {
      await onDownload(target.model);
    }
  }
  function cancelTinyAsrRun() {
    packRun.bump();
    tinyasr.cancel();
  }
  let notice: { kind: "engine-switch" | "language"; value: ModelLanguageNotice } | null = null;
  if (held && (cloudNoticeId === undefined || sourceFilter === "local")) {
    const target = held.download;
    const row = target ? modelsByName[target.model] : undefined;
    notice = { kind: "language", value: pendingLanguageNotice(
      held, row ? localModelSize(row) : null, target ? heldDownloadProgress ?? held.progress ?? (verifyingModels.has(target.model) ? 100 : 0) : 0,
      () => {
        if (target) void language.awaitDownload(target, held).then((started) => {
          if (started) return startRecommendedDownload(target);
        }).catch((error: unknown) => showLanguageProblem(`Couldn't change the language to ${languageName(held.language)}`, error));
      },
      () => {
        if (!target) return;
        if (target.engine === "tinyasr") cancelTinyAsrRun();
        else void onCancelDownload(target.model);
      },
      () => setSourceFilter("cloud"),
    ) };
  } else if (undoProblem) {
    const from = undoProblem.from;
    notice = { kind: "engine-switch", value: {
      title: `Couldn't go back to ${from.label}`,
      description: undoProblem.status === "removed" ? `${from.label} is no longer on this ${machineName()}.` : `You picked another model since. ${activeSourceName} stays in use.`,
      actions: undoProblem.status === "removed" ? [{ label: `Download ${from.label}`, run: () => { setUndoProblem(null); void onDownload(from.model); } }] : [dismiss],
    } };
  } else if (shownSwitch) {
    const { description } = engineSwitchNotice(shownSwitch, language.spokenLanguages);
    notice = { kind: "engine-switch", value: {
      title: `Switched to ${shownSwitch.to.label}`,
      description: shownSwitch.after_download ? `${shownSwitch.from.label} can't transcribe ${languageName(shownSwitch.language)}. ${shownSwitch.to.label} can.` : description,
      actions: [{ label: "Undo", run: () => { void undo(shownSwitch); } }, dismiss],
    } };
  } else {
    const alternative = languageStatus?.alternative;
    const existing = sourceBlocked || language.languageValue === "auto" ? null : languageNotice(
      languageStatus && cloudBlocked && alternative && isCloudEngine(alternative.engine)
        ? { ...languageStatus, alternative: null }
        : languageStatus,
    );
    if (existing) {
      const { action, download } = existing;
      notice = { kind: "language", value: { ...existing, actions: action ? [{ label: action.label, run: () => selectModel(action.alternative.model) }]
        : download ? [{ label: download.label, run: () => {
            if (!onDevice) return;
            void language.awaitDownload(download.alternative).then((started) => {
              if (started) return startRecommendedDownload(download.alternative);
            }).catch((error: unknown) => showLanguageProblem(`Couldn't change the language to ${languageName(language.languageValue)}`, error));
          } }] : [] } };
    }
  }
  function showLanguageProblem(title: string, error: unknown) {
    setLanguageProblem({ title, reason: getErrorMessage(error, "The change wasn't saved.") });
  }
  function downloadPack(id: string) {
    void tinyasr.change(id, true).catch((error: unknown) =>
      showLanguageProblem("Couldn't download the language pack", error),
    );
  }
  function setupSoniox() {
    setSourceFilter("cloud");
    const soniox = modelsByName.soniox;
    if (soniox && isCloudModel(soniox) && soniox.downloaded && !soniox.requires_setup) {
      selectModel("soniox");
    } else {
      cloud.openCloudModal("soniox", "connect");
    }
  }
  async function chooseLanguage(value: string) {
    automatic.dismissUndo();
    if (value === held?.language) return;
    if (value === "auto") {
      try {
        await language.handleLanguageChange("auto");
        setLanguageProblem(null);
      } catch (error) {
        showLanguageProblem("Couldn't change the language to Automatic", error);
      }
      return;
    }
    packRun.bump();
    if (tinyasr.busy || held?.download?.engine === "tinyasr") tinyasr.cancel();
    try {
      if (onDevice) {
        const result = await language.chooseLanguageOnDevice(value);
        if (result.status === "saved" && result.change) engineSwitch.show(result.change);
        else engineSwitch.reload();
        refreshPending();
      } else {
        await language.handleLanguageChange(value);
      }
      setUndoProblem(null);
      setLanguageProblem(null);
    } catch (error) {
      showLanguageProblem(`Couldn't change the language to ${languageName(value)}`, error);
    }
  }
  async function undo(change: EngineSwitch) {
    try {
      const result = await language.undoEngineSwitch();
      engineSwitch.show(null);
      setUndoProblem(result.status === "restored" ? null : { status: result.status, from: change.from });
      setLanguageProblem(null);
    } catch (error) {
      showLanguageProblem(`Couldn't go back to ${change.from.label}`, error);
    }
  }
  function isLocal(name: string) {
    return models.some(([key, model]) => key === name && isLocalModel(model));
  }
  function refuseBlocked(name: string) {
    if (!cloudBlocked || !providers.some(([key]) => key === name)) return false;
    setSelectProblem({ model: name, reason: cloudBlocked });
    return true;
  }
  async function select(name: string) {
    if (refuseBlocked(name)) return;
    try {
      await onSelect(name);
      if (remotes.sourceChoiceRequired) await remotes.fetchActiveRemoteServer();
      setUndoProblem(null);
      setSelectProblem((problem) => (problem?.load && problem.model === name ? problem : null));
    } catch (error) {
      setSelectProblem({ model: name, reason: friendlyModelError(error, "The change wasn't saved.") });
    } finally {
      if (isLocal(name)) {
        await modelLoading.refresh();
        setPendingSelect((pending) => (pending === name ? null : pending));
      }
    }
  }
  function selectModel(name: string) {
    setPendingSuccessor(null);
    if (refuseBlocked(name)) return;
    if (isLocal(name)) setPendingSelect(name);
    void remotes.clearActiveRemote().then(() => select(name));
  }
  /** Switch to a leaving-soon model's successor: download first when missing, never delete the old model. */
  function switchToSuccessor(_from: string, successor: ModelSuccessor) {
    const target = modelsByName[successor.model];
    if (target && isLocalModel(target) && target.downloaded && !target.requires_setup) {
      setPendingSuccessor(null);
      selectModel(successor.model);
      return;
    }
    const expectedCurrent = currentModel ?? null;
    setPendingSuccessor({ expectedCurrent, to: successor.model });
    const clear = () => {
      setPendingSuccessor((pending) =>
        pending &&
        pending.to === successor.model &&
        pending.expectedCurrent === expectedCurrent
          ? null
          : pending,
      );
    };
    try {
      void Promise.resolve(onDownload(successor.model)).catch(clear);
    } catch {
      clear();
    }
  }

  const problem = languageProblem ?? (selectProblem ? { title: `Couldn't ${selectProblem.load ? "load" : "switch to"} ${modelLabel(selectProblem.model)}`, reason: selectProblem.reason } : null);

  const sourceStatus: ActiveSourceStatus = remotes.sourceChoiceRequired
    ? "choose"
    : sourceBlocked
      ? "blocked"
    : currentLoad === "loading"
      ? "loading"
      : currentLoad === "failed"
        ? "failed"
        : "ready";
  const statusLine = remotes.sourceChoiceRequired
    ? "Couldn’t read network settings. Choose a model for this session."
    : sourceBlocked
      ? `Local model required. ${activeSourceName} is off.`
    : currentLoad === "loading"
      ? `Loading ${activeSourceName}…`
      : currentLoad === "failed"
        ? `Not loaded: ${activeSourceName}`
        : activeSourceName === activeSourceFamily
          ? `In use: ${activeSourceName}`
          : `In use: ${activeSourceName} · ${activeSourceFamily}`;
  const activeFacts = remotes.sourceChoiceRequired
    ? "Pick what transcribes for this session."
    : sourceBlocked
      ? `${blockedNotice(policy).replace(/\.$/, "")} · Choose a model on this ${machineName()} to dictate.`
    : missingTinyPack
      ? "Choose a language pack below to start dictating."
    : remotes.activeRemoteServer
      ? [activeServer?.model ? modelLabel(activeServer.model) : null, "On your local network"]
          .filter(Boolean)
          .join(" · ")
      : selectedModel && isCloudModel(selectedModel)
        ? `${cloudCapabilityLabel(selectedModel.engine)} · Audio leaves this ${machineName()}`
        : `${(selectedModel?.speed_score ?? 0) >= 8 ? "Fast · " : ""}Works offline on this ${machineName()}`;

  const activeTileId = remotes.activeRemoteServer
    ? "server"
    : selectedModel && currentModel && !remotes.sourceChoiceRequired
      ? isCloudModel(selectedModel)
        ? selectedModel.engine
        : localModelMaker(currentModel, selectedModel.engine)
      : null;
  const activeTile = activeTileId ? <ProviderBrandIcon providerId={activeTileId} size={8} /> : null;

  const tabs: readonly { value: SourceFilter; label: string; inUse: boolean }[] = [
    { value: "local", label: isMacOS ? "This Mac" : "This PC", inUse: !remotes.sourceChoiceRequired && !sourceBlocked && trackedSource === "local" },
    { value: "cloud", label: "Cloud", inUse: !remotes.sourceChoiceRequired && !sourceBlocked && trackedSource === "cloud" },
    { value: "remote", label: "Another computer", inUse: !remotes.sourceChoiceRequired && !sourceBlocked && trackedSource === "remote" },
  ];

  const recommendationHeading = recommendation
    ? language.spokenLanguages.length === 1
      ? `Recommended for ${languageName(language.spokenLanguages[0])}`
      : "Recommended for your languages"
    : null;

  const showAdvanced = !remotes.activeRemoteServer;

  return (
    <>
      <SettingsPage>
        <ModelsSourcesHeader />
        <TranscriptionHeader
          source={
            <ActiveSourceCard
              status={sourceStatus}
              name={activeSourceName}
              facts={activeFacts}
              statusLine={statusLine}
              tile={activeTile}
            />
          }
          realtime={<RealtimeWordsRow engine={language.currentEngine} modelName={language.currentModelName} />}
          language={held?.language ?? language.languageValue}
          spokenLanguages={language.spokenLanguages}
          lockedLanguage={language.languageValue === "auto" ? "" : language.languageValue}
          supportedLanguages={pickerLanguages}
          disabled={!language.settings}
          saving={automatic.saving}
          onLanguageChange={(value) => void chooseLanguage(value)}
          onSpokenChange={(value) => void automatic.saveSpoken(value)}
          readiness={readiness}
          onGetPack={downloadPack}
        />
        <AutomaticLanguageNotices
          spokenLanguages={language.spokenLanguages}
          speechLanguage={language.languageValue}
          localModel={trackedSource === "local" && selectedModel !== undefined && isLocalModel(selectedModel)}
          cloudAllowed={policyLoaded && !(policy.disable_cloud_stt || policy.local_only || settings?.local_only_mode === true)}
          onEnableAutomatic={() => void automatic.enableAutomatic()}
          onSetupSoniox={setupSoniox}
        />
        {notice ? <LanguageNoticeCard kind={notice.kind} notice={notice.value} /> : null}
        {problem ? (
          <Alert data-testid="model-select-problem">
            <AlertCircle className="text-warn" />
            <AlertTitle>{problem.title}</AlertTitle>
            <AlertDescription>
              <p>{problem.reason}</p>
              <Button variant="ghost" size="sm" className="mt-2 w-fit" onClick={() => languageProblem ? setLanguageProblem(null) : setSelectProblem(null)}>
                Got it
              </Button>
            </AlertDescription>
          </Alert>
        ) : null}
        <SourceTabs
          value={sourceFilter}
          tabs={tabs}
          onValueChange={(value) => setSourceFilter(value)}
        />
        {sourceFilter === "local" ? (
          <>
            <LocalModelsPanel
              models={local}
              tinyasr={tinyasr}
              recommendation={recommendation}
              recommendationHeading={recommendationHeading}
              value={trackedSource === "local" ? (activeModel ?? "") : ""}
              onValueChange={selectModel}
              downloadProgress={downloadProgress}
              downloadPhases={downloadPhases}
              verifyingModels={verifyingModels}
              downloadErrors={downloadErrors}
              onDownload={onDownload}
              onDelete={onDelete}
              onCancelDownload={onCancelDownload}
              onRepair={onRepair}
              onSelect={onSelect}
              onSwitchSuccessor={switchToSuccessor}
              currentModel={activeModel}
              activeRemoteServer={remotes.activeRemoteServer}
              clearActiveRemote={remotes.clearActiveRemote}
              loadingModel={loadingModel}
              failedModel={modelLoading.failed}
              dictationLanguage={held?.language ?? language.languageValue}
              nanoMetalPilot={settings?.labs_own_nano_metal ?? false}
              isLoading={isLoading}
            />
          </>
        ) : null}
        {sourceFilter === "cloud" ? (
          <CloudProvidersPanel
            providers={providers}
            value={trackedSource === "cloud" && !cloudBlocked ? (activeModel ?? "") : ""}
            onValueChange={selectModel}
            currentModel={cloudBlocked ? undefined : activeModel}
            activeRemoteServer={remotes.activeRemoteServer}
            onSelect={onSelect}
            clearActiveRemote={remotes.clearActiveRemote}
            cloud={cloud}
            blocked={cloudBlocked}
          />
        ) : null}
        <RemoteServersBlock
          remotes={remotes}
          visible={sourceFilter === "remote"}
          blocked={policy.disable_network_sharing ? blockedNotice(policy) : undefined}
        />
        {showAdvanced ? (
          <Collapsible className="overflow-hidden rounded-[14px] border border-border bg-card">
            <CollapsibleTrigger className="group flex w-full items-center gap-3 px-4 py-3 text-left outline-none transition-colors hover:bg-muted/40 focus-visible:bg-muted/50">
              <span className="min-w-0 flex-1">
                <span className="block text-[13.5px] font-medium text-foreground">Advanced</span>
                <span className="mt-0.5 block text-xs text-muted-foreground">
                  Paragraphs, cleanup and performance for the model in use.
                </span>
              </span>
              <ChevronDown className="size-4 shrink-0 text-muted-foreground transition-transform group-data-[panel-open]:rotate-180" aria-hidden />
            </CollapsibleTrigger>
            <CollapsibleContent className="border-t border-border/70 px-4 pb-4">
              <ModelOptions
                engine={language.currentEngine}
                modelName={language.currentModelName}
                activeLanguage={language.languageValue}
                isEnglishOnlyModel={language.isEnglishOnlyModel}
              />
              <div className="mt-3 flex flex-col gap-3">
                {language.currentEngine === "whisper" && trackedSource === "local" ? (
                  <WhisperSpeedCard />
                ) : null}
                {trackedSource === "local" ? <TranscriptionPerformanceCard /> : null}
              </div>
            </CollapsibleContent>
          </Collapsible>
        ) : null}
      </SettingsPage>
      <CloudApiKeyModal cloud={cloud} />
    </>
  );
}
