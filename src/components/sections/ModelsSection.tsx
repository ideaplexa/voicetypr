import { useTauriEvent } from "@/hooks/useTauriEvent";
import { RadioGroup } from "@base-ui/react/radio-group";
import { invoke } from "@tauri-apps/api/core";
import { ChoiceCard, SettingRow, SettingsCard, SettingsPage } from "@/components/settings/settings-ui";
import { SonioxStorageCard } from "@/components/SonioxStorageCard";
import { LanguageSelection } from "@/components/LanguageSelection";
import { SpokenLanguagesSelection } from "@/components/SpokenLanguagesSelection";
import { useSettings } from "@/contexts/SettingsContext";
import { isMacOS } from "@/lib/platform";
import { isCloudModel, isLocalModel } from "@/types";
import { friendlyModelError } from "@/lib/friendlyErrors";
import { getModelDisplayName, humanizeModelId } from "@/lib/model-display";
import { resolveCloudModelLabel } from "@/lib/cloudProviders";
import { AlertCircle, Cloud, Laptop, Network } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/settings/SettingsButton";
import { getErrorMessage } from "@/utils/error";
import { useEffect, useRef, useState } from "react";
import { CloudApiKeyModal } from "./models/CloudProvidersBlock";
import { CloudModelCard } from "./models/CloudModelCard";
import { LocalModelsList, localModelSize } from "@/components/sections/models/LocalModelsList";
import { LanguageNoticeCard, pendingLanguageNotice, type ModelLanguageNotice } from "@/components/sections/models/LanguageNotices";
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
  const { refreshSettings } = useSettings();
  const selectedModel = models.find(([name]) => name === currentModel)?.[1];
  const remotes = useRemoteServers();
  const activeModel = remotes.sourceChoiceRequired ? undefined : currentModel;
  const language = useSpokenLanguage(selectedModel?.supported_languages ?? undefined);
  const languageStatus = useLanguageStatus();
  const engineSwitch = useEngineSwitch();
  const [undoProblem, setUndoProblem] = useState<{ status: "removed" | "changed"; from: EngineSwitch["from"] } | null>(null);
  const [selectProblem, setSelectProblem] = useState<{
    model: string;
    reason: string;
    load?: boolean;
  } | null>(null);
  const [languageProblem, setLanguageProblem] = useState<{ title: string; reason: string } | null>(null);
  const savingSpoken = useRef(false);
  const [spokenSaveInFlight, setSpokenSaveInFlight] = useState(false);
  const { pending, recommendation, refreshPending } = useLanguageRecommendations(language.settings, language.spokenLanguages);
  const [pendingSelect, setPendingSelect] = useState<string | null>(null);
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
  const modelLabel = (name: string) => getModelDisplayName(name, Object.fromEntries(models)) || humanizeModelId(name);
  useTauriEvent<{ model: string; reason: string }>("engine-switch-save-failed", ({ model, reason }) => {
    setLanguageProblem({ title: `Couldn't switch to ${modelLabel(model)}`, reason: friendlyModelError(reason, "The change wasn't saved.") });
  });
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
  const held = onDevice && pending?.from.model === currentModel && pending?.from.engine === language.currentEngine && pending.from_language === language.languageValue ? pending : null;
  const activeCloudHold = useRef<number | undefined>(undefined);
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
  let notice: { kind: "engine-switch" | "language"; value: ModelLanguageNotice } | null = null;
  if (held && (cloudNoticeId === undefined || sourceFilter === "local")) {
    const target = held.download;
    const row = models.find(([name]) => name === target?.model)?.[1];
    notice = { kind: "language", value: pendingLanguageNotice(
      held, row ? localModelSize(row) : null, target ? downloadProgress[target.model] ?? held.progress ?? (verifyingModels.has(target.model) ? 100 : 0) : 0,
      () => {
        if (target) void language.awaitDownload(target, held).then((started) => {
          if (started && downloadProgress[target.model] === undefined && !verifyingModels.has(target.model)) return onDownload(target.model);
        }).catch((error: unknown) => showLanguageProblem(`Couldn't change the language to ${languageName(held.language)}`, error));
      },
      () => { if (target) void onCancelDownload(target.model); },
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
    const existing = languageNotice(languageStatus);
    if (existing) {
      const { action, download } = existing;
      notice = { kind: "language", value: { ...existing, actions: action ? [{ label: action.label, run: () => selectModel(action.alternative.model) }]
        : download ? [{ label: download.label, run: () => {
            if (!onDevice) return;
            void language.awaitDownload(download.alternative).then((started) => {
              if (started && downloadProgress[download.alternative.model] === undefined && !verifyingModels.has(download.alternative.model)) return onDownload(download.alternative.model);
            }).catch((error: unknown) => showLanguageProblem(`Couldn't change the language to ${languageName(language.languageValue)}`, error));
          } }] : [] } };
    }
  }
  function showLanguageProblem(title: string, error: unknown) {
    setLanguageProblem({ title, reason: getErrorMessage(error, "The change wasn't saved.") });
  }
  async function saveSpoken(value: string[]) {
    if (savingSpoken.current) return;
    savingSpoken.current = true;
    setSpokenSaveInFlight(true);
    try {
      await language.updateSettings({ spoken_languages: value }, { publishAfterSave: true });
      setLanguageProblem(null);
    } catch (error) {
      showLanguageProblem("Couldn't save your languages", error);
    } finally {
      savingSpoken.current = false;
      setSpokenSaveInFlight(false);
    }
  }
  async function chooseLanguage(value: string) {
    if (value === held?.language) return;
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
  async function select(name: string) {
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
    if (isLocal(name)) setPendingSelect(name);
    void remotes.clearActiveRemote().then(() => select(name));
  }
  const selectedOptions = (
    <ModelOptions
      engine={language.currentEngine}
      modelName={language.currentModelName}
      languageValue={held?.language ?? language.languageValue}
      activeLanguage={language.languageValue}
      spokenLanguages={language.spokenLanguages}
      isEnglishOnlyModel={language.isEnglishOnlyModel}
      supportedLanguages={pickerLanguages}
      onLanguageChange={(value) => void chooseLanguage(value)}
      notice={notice ? <LanguageNoticeCard kind={notice.kind} notice={notice.value} /> : null}
    />
  );
  const problem = languageProblem ?? (selectProblem ? { title: `Couldn't ${selectProblem.load ? "load" : "switch to"} ${modelLabel(selectProblem.model)}`, reason: selectProblem.reason } : null);
  return (
    <>
      <SettingsPage>
        <ModelsSourcesHeader />
        <section className="rounded-[14px] border border-border bg-card px-[18px] py-2">
          <SettingRow
            title="Languages you speak"
            description="Voicetypr recommends the models that can transcribe all of them."
            control={<SpokenLanguagesSelection value={language.spokenLanguages} locked={language.languageValue} disabled={!language.settings} saving={spokenSaveInFlight} onValueChange={(value) => void saveSpoken(value)} />}
          />
        </section>
        <p className="text-sm font-medium text-foreground" role="status">
          {remotes.sourceChoiceRequired
            ? "Couldn’t read network settings. Choose a model for this session."
            : `${currentLoad === "loading"
              ? `Loading ${activeSourceName}…`
              : currentLoad === "failed"
                ? `Not loaded: ${activeSourceName}`
                : `In use: ${activeSourceName}`} · ${activeSourceFamily}`}
        </p>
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
        <div className="grid gap-3 sm:grid-cols-3" aria-label="Transcription sources">
          {sourceCards.map((source) => (
            <ChoiceCard
              key={source.value}
              {...source}
              tag={!remotes.sourceChoiceRequired && source.value === trackedSource ? "In use" : source.tag}
              active={!remotes.sourceChoiceRequired && source.value === trackedSource}
              selected={sourceFilter === source.value}
              onSelect={() => setSourceFilter(source.value)}
            />
          ))}
        </div>
        {sourceFilter === "local" ? (
          <SettingsCard
            title="Model"
            action={recommendation ? (
              <span className="text-xs text-muted-foreground">
                Recommended for {language.spokenLanguages.length === 1 ? languageName(language.spokenLanguages[0]) : "your languages"}: {recommendation.label}
              </span>
            ) : null}
            className="!p-0 overflow-hidden [&>div:first-child]:px-4 [&>div:first-child]:py-3 [&>div:first-child]:border-b [&>div:first-child]:border-border [&>div:last-child]:mt-0"
          >
            <RadioGroup
              aria-label="Local models"
              value={trackedSource === "local" ? (activeModel ?? "") : ""}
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
                currentModel={activeModel}
                loadingModel={loadingModel}
                failedModel={modelLoading.failed}
                activeRemoteServer={remotes.activeRemoteServer}
                clearActiveRemote={remotes.clearActiveRemote}
                selectedOptions={selectedOptions}
                dictationLanguage={held?.language ?? language.languageValue}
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
            description="Your own API key connects each provider. Dictionary words and corrections may be sent as context; snippets are not sent."
            className="!p-0 overflow-hidden [&>div:first-child]:px-4 [&>div:first-child]:py-3 [&>div:first-child]:border-b [&>div:first-child]:border-border [&>div:last-child]:mt-0"
          >
            <RadioGroup
              className="divide-y divide-border"
              aria-label="Cloud providers"
              value={trackedSource === "cloud" ? (activeModel ?? "") : ""}
              onValueChange={selectModel}
            >
              {providers.map(([name, model]) => (
                <CloudModelCard
                  key={name}
                  name={name}
                  model={model}
                  currentModel={activeModel}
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
        {sourceFilter === "remote" && remotes.activeRemoteServer && language.spokenLanguages.length > 1 ? (
          <SettingsCard
            title="Dictating in"
            description="The language you're speaking now."
          >
            <LanguageSelection
              value={language.languageValue}
              label="Dictating in"
              priorityLanguages={language.spokenLanguages}
              onValueChange={(value) => void chooseLanguage(value)}
            />
          </SettingsCard>
        ) : null}
        {sourceFilter === "local" && language.currentEngine === "whisper" ? (
          <WhisperSpeedCard />
        ) : null}
        {sourceFilter === "cloud" &&
        providers.some(
          ([name, model]) => name === "soniox" && model.downloaded && !model.requires_setup,
        ) ? (
          <SonioxStorageCard />
        ) : null}
        {sourceFilter === "local" ? <TranscriptionPerformanceCard /> : null}
      </SettingsPage>
      <CloudApiKeyModal cloud={cloud} />
    </>
  );
}
