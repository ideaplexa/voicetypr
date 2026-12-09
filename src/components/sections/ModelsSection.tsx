import { useTauriEvent } from "@/hooks/useTauriEvent";
import { RadioGroup } from "@base-ui/react/radio-group";
import { ChoiceCard, SettingsCard, SettingsPage } from "@/components/settings/settings-ui";
import { SonioxStorageCard } from "@/components/SonioxStorageCard";
import { LanguageSelection } from "@/components/LanguageSelection";
import { useSettings } from "@/contexts/SettingsContext";
import { isMacOS } from "@/lib/platform";
import { isCloudModel, isLocalModel } from "@/types";
import { getModelDisplayName, humanizeModelId } from "@/lib/model-display";
import { resolveCloudModelLabel } from "@/lib/cloudProviders";
import { AlertCircle, Cloud, Laptop, Network } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/settings/SettingsButton";
import { getErrorMessage } from "@/utils/error";
import { useEffect, useRef, useState } from "react";
import { CloudApiKeyModal } from "./models/CloudProvidersBlock";
import { CloudModelCard } from "./models/CloudModelCard";
import { LocalModelsList } from "./models/LocalModelsList";
import { ModelOptions } from "./models/ModelOptions";
import { ModelsSourcesHeader } from "./models/ModelsSourcesHeader";
import { RemoteServersBlock } from "./models/RemoteServersBlock";
import { WhisperSpeedCard } from "./models/WhisperSpeedCard";
import { TranscriptionPerformanceCard } from "./recording/TranscriptionPerformanceCard";
import type { ModelsSectionProps, SourceFilter } from "./models/types";
import { useCloudProviders } from "./models/useCloudProviders";
import { useModelLoading } from "./models/useModelLoading";
import { useRemoteServers } from "./models/useRemoteServers";
import { useSpokenLanguage } from "./models/useSpokenLanguage";
import { languageNotice, useLanguageStatus } from "@/lib/language-status";
import { engineSwitchNotice, useEngineSwitch } from "@/lib/engine-switch";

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
  const { refreshSettings } = useSettings();
  const selectedModel = models.find(([name]) => name === currentModel)?.[1];
  const remotes = useRemoteServers();
  const language = useSpokenLanguage(selectedModel?.supported_languages ?? undefined);
  const languageStatus = useLanguageStatus();
  const engineSwitch = useEngineSwitch();
  const [undoProblem, setUndoProblem] = useState<string | null>(null);
  const [selectProblem, setSelectProblem] = useState<{
    model: string;
    reason: string;
    load?: boolean;
  } | null>(null);
  const [pendingSelect, setPendingSelect] = useState<string | null>(null);
  const modelLoading = useModelLoading((model, reason) => {
    if (model === currentModel) setSelectProblem({ model, reason, load: true });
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
  const [localSourceFilter, setLocalSourceFilter] = useState<SourceFilter>(trackedSource);
  const sourceFilter = controlledSourceFilter ?? localSourceFilter;
  const setSourceFilter = onSourceFilterChange ?? setLocalSourceFilter;
  const lastTrackedSource = useRef(trackedSource);
  useEffect(() => {
    if (trackedSource !== lastTrackedSource.current) {
      lastTrackedSource.current = trackedSource;
      setSourceFilter(trackedSource);
    }
  }, [trackedSource, setSourceFilter]);
  useTauriEvent<{ model: string; engine: string }>("model-changed", () => {
    void remotes.fetchActiveRemoteServer();
    void remotes.fetchRemoteServers();
    void refreshSettings();
  });

  const local = models
    .filter(([, model]) => isLocalModel(model))
    .sort(([a], [b]) => Number(b === currentModel) - Number(a === currentModel));
  const providers = models
    .filter(([, model]) => isCloudModel(model))
    .sort(([a], [b]) => Number(b === currentModel) - Number(a === currentModel));
  const sourceCards = [
    {
      value: "local" as const,
      label: isMacOS ? "On this Mac" : "On this PC",
      description: "Private and offline. No account, no cost per minute.",
      tag: "Recommended",
      icon: Laptop,
    },
    {
      value: "cloud" as const,
      label: "Cloud",
      description: "Soniox, Deepgram and more with your own API key.",
      tag: providers.some(([, model]) => model.downloaded && !model.requires_setup)
        ? "Key added"
        : "Needs a key",
      icon: Cloud,
    },
    {
      value: "remote" as const,
      label: "Another computer",
      description: "Use a stronger Voicetypr on your network.",
      tag: "Local network",
      icon: Network,
    },
  ];
  const activeSourceName = remotes.activeRemoteServer
    ? (() => {
        const server = remotes.remoteServers.find((item) => item.id === remotes.activeRemoteServer);
        return server?.name || getModelDisplayName(server?.model) || "Another computer";
      })()
    : selectedModel && isCloudModel(selectedModel)
      ? resolveCloudModelLabel(selectedModel) ||
        getModelDisplayName(currentModel, Object.fromEntries(models)) ||
        "Cloud"
      : getModelDisplayName(currentModel, Object.fromEntries(models)) ||
        (currentModel ? humanizeModelId(currentModel) : "No model selected");
  const loadingModel = pendingSelect ?? modelLoading.loading;
  const localInUse = !remotes.activeRemoteServer && trackedSource === "local" && currentModel;
  const currentLoad =
    localInUse && loadingModel === currentModel
      ? "loading"
      : localInUse && modelLoading.failed === currentModel
        ? "failed"
        : "ready";
  const activeSourceFamily = sourceCards.find((source) => source.value === trackedSource)?.label;
  // On a local model every language is offered: picking one this model can't do
  // switches to a downloaded model that can (with Undo), or offers the download.
  const onDevice =
    !remotes.activeRemoteServer && (language.currentEngine === "whisper" || language.currentEngine === "parakeet");
  const pickerLanguages = onDevice ? undefined : (languageStatus?.supported ?? language.supportedLanguages);
  const shownSwitch =
    engineSwitch.change && engineSwitch.change.to.model === language.currentModelName
      ? engineSwitch.change
      : null;
  const switchNotice = undoProblem
    ? { title: "Couldn't go back", description: undoProblem, canUndo: false }
    : shownSwitch
      ? { ...engineSwitchNotice(shownSwitch, language.spokenLanguages), canUndo: true }
      : null;
  const notice = languageNotice(languageStatus);
  const noticeDownload = notice?.download?.alternative.model;
  const languageDownloadProgress =
    noticeDownload === undefined ? null : (downloadProgress[noticeDownload] ?? null);
  const selectedOptions = (
    <ModelOptions
      engine={language.currentEngine}
      modelName={language.currentModelName}
      languageValue={language.languageValue}
      isEnglishOnlyModel={language.isEnglishOnlyModel}
      offersEveryLanguage={onDevice}
      supportedLanguages={pickerLanguages}
      onLanguageChange={
        onDevice
          ? (value) =>
              void language.chooseLanguageOnDevice(value).then(() => {
                setUndoProblem(null);
                // The backend's switch, not this answer: a newer choice may have voided it.
                engineSwitch.reload();
              })
          : language.handleLanguageChange
      }
      languageNotice={notice}
      onUseAlternative={(alternative) => selectModel(alternative.model)}
      onDownloadForLanguage={(alternative) =>
        void language.awaitDownload(alternative).then(() => onDownload(alternative.model))
      }
      languageDownloadProgress={languageDownloadProgress}
      engineSwitch={switchNotice}
      onUndoEngineSwitch={() =>
        void language.undoEngineSwitch().then((problem) => {
          engineSwitch.show(null);
          setUndoProblem(problem);
        })
      }
      onDismissEngineSwitch={() => {
        setUndoProblem(null);
        engineSwitch.dismiss();
      }}
    />
  );
  function isLocal(name: string) {
    return models.some(([key, model]) => key === name && isLocalModel(model));
  }
  async function select(name: string) {
    try {
      await onSelect(name);
      setSelectProblem((problem) => (problem?.load && problem.model === name ? problem : null));
    } catch (error) {
      setSelectProblem({ model: name, reason: getErrorMessage(error, "The change wasn't saved.") });
    } finally {
      if (isLocal(name)) {
        await modelLoading.refresh();
        setPendingSelect((pending) => (pending === name ? null : pending));
      }
    }
  }
  function selectModel(name: string) {
    if (isLocal(name)) setPendingSelect(name);
    void remotes.clearActiveRemote().then(() => select(name));
  }
  const selectProblemModel = selectProblem
    ? getModelDisplayName(selectProblem.model, Object.fromEntries(models)) || humanizeModelId(selectProblem.model)
    : null;
  return (
    <>
      <SettingsPage>
        <ModelsSourcesHeader />
        <p className="text-sm font-medium text-foreground" role="status">
          {currentLoad === "loading"
            ? `Loading ${activeSourceName}…`
            : currentLoad === "failed"
              ? `Not loaded: ${activeSourceName}`
              : `In use: ${activeSourceName}`}{" "}
          · {activeSourceFamily}
        </p>
        {selectProblem ? (
          <Alert data-testid="model-select-problem">
            <AlertCircle className="text-warn" />
            <AlertTitle>
              {selectProblem.load ? "Couldn't load" : "Couldn't switch to"} {selectProblemModel}
            </AlertTitle>
            <AlertDescription>
              <p>{selectProblem.reason}</p>
              <Button variant="ghost" size="sm" className="mt-2 w-fit" onClick={() => setSelectProblem(null)}>
                Got it
              </Button>
            </AlertDescription>
          </Alert>
        ) : null}
        <div className="grid gap-3 sm:grid-cols-3" aria-label="Transcription sources">
          {sourceCards.map((source) => (
            <ChoiceCard
              key={source.value}
              {...source}
              tag={source.value === trackedSource ? "In use" : source.tag}
              active={source.value === trackedSource}
              selected={sourceFilter === source.value}
              onSelect={() => setSourceFilter(source.value)}
            />
          ))}
        </div>
        {sourceFilter === "local" ? (
          <SettingsCard
            title="Model"
            action={
              <span className="text-xs text-muted-foreground">
                {isMacOS
                  ? "Fastest on Apple Silicon: Parakeet"
                  : "Choose an offline model for this PC"}
              </span>
            }
            className="!p-0 overflow-hidden [&>div:first-child]:px-4 [&>div:first-child]:py-3 [&>div:first-child]:border-b [&>div:first-child]:border-border [&>div:last-child]:mt-0"
          >
            <RadioGroup
              aria-label="Local models"
              value={trackedSource === "local" ? (currentModel ?? "") : ""}
              onValueChange={selectModel}
            >
              <LocalModelsList
                models={local}
                downloadProgress={downloadProgress}
                downloadPhases={downloadPhases}
                verifyingModels={verifyingModels}
                downloadErrors={downloadErrors}
                onDownload={onDownload}
                onDelete={onDelete}
                onCancelDownload={onCancelDownload}
                onRepair={onRepair}
                onSelect={onSelect}
                currentModel={currentModel}
                loadingModel={loadingModel}
                failedModel={modelLoading.failed}
                activeRemoteServer={remotes.activeRemoteServer}
                clearActiveRemote={remotes.clearActiveRemote}
                selectedOptions={selectedOptions}
              />
            </RadioGroup>
            {local.length === 0 && (
              <p className="px-4 pb-4 text-sm text-muted-foreground">
                {isLoading ? "Loading models…" : "No local models available."}
              </p>
            )}
          </SettingsCard>
        ) : null}
        {sourceFilter === "cloud" ? (
          <SettingsCard
            title="Cloud providers"
            description="Your own API key connects each provider. Personal Library words and corrections may be sent as context; snippets are not sent."
            className="!p-0 overflow-hidden [&>div:first-child]:px-4 [&>div:first-child]:py-3 [&>div:first-child]:border-b [&>div:first-child]:border-border [&>div:last-child]:mt-0"
          >
            <RadioGroup
              className="divide-y divide-border"
              aria-label="Cloud providers"
              value={trackedSource === "cloud" ? (currentModel ?? "") : ""}
              onValueChange={selectModel}
            >
              {providers.map(([name, model]) => (
                <CloudModelCard
                  key={name}
                  name={name}
                  model={model}
                  currentModel={currentModel}
                  activeRemoteServer={remotes.activeRemoteServer}
                  onSelect={onSelect}
                  clearActiveRemote={remotes.clearActiveRemote}
                  openCloudModal={cloud.openCloudModal}
                  onDisconnect={cloud.handleCloudDisconnect}
                  onModelChange={cloud.handleCloudModelChange}
                  selectedOptions={selectedOptions}
                />
              ))}
            </RadioGroup>
            {providers.length === 0 && (
              <p className="px-4 pb-4 text-sm text-muted-foreground">
                No cloud providers available.
              </p>
            )}
          </SettingsCard>
        ) : null}
        <RemoteServersBlock remotes={remotes} visible={sourceFilter === "remote"} />
        {sourceFilter === "remote" && remotes.activeRemoteServer ? (
          <SettingsCard
            title="Language"
            description="Sent to the remote model. Supported languages depend on that model."
          >
            <LanguageSelection
              value={language.languageValue}
              onValueChange={(value) => void language.handleLanguageChange(value)}
            />
          </SettingsCard>
        ) : null}
        {language.currentEngine === "whisper" ? <WhisperSpeedCard /> : null}
        {sourceFilter === "cloud" &&
        providers.some(
          ([name, model]) => name === "soniox" && model.downloaded && !model.requires_setup,
        ) ? (
          <SonioxStorageCard />
        ) : null}
        <TranscriptionPerformanceCard />
      </SettingsPage>
      <CloudApiKeyModal cloud={cloud} />
    </>
  );
}
