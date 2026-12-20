import { toast } from "sonner";
import { ProviderSetupDialog } from "@/components/polish/ProviderSetupDialog";
import { useSettings } from "@/contexts/SettingsContext";
import { EnhancementsHeader, type PolishOutcome } from "@/components/polish/EnhancementsHeader";
import { EnhancementSettings } from "@/components/EnhancementSettings";
import { EnhancementsProviderModals } from "@/components/polish/EnhancementsProviderModals";
import { useAiProviderSettings, type ProviderTab } from "@/components/polish/useAiProviderSettings";
import { usePolishSectionSettings } from "@/components/polish/usePolishSectionSettings";
import { usePolishSettingsLoad } from "@/components/polish/usePolishSettingsLoad";
import {
  AGENT_CLI_DEFAULT_LABEL,
  formatAgentCliReasoning,
  defaultAgentCliReasoning,
  isAgentCliProvider,
  shortModelName,
} from "@/components/polish/agentCli";
import { useCallback, useEffect, useState } from "react";
import { useReadinessState } from "@/contexts/ReadinessContext";
import { LearnedToneSetting } from "@/components/polish/LearnedToneSetting";
import { KeepWordsSetting } from "@/components/polish/KeepWordsSetting";
import { PolishContextSetting } from "@/components/polish/PolishContextSetting";
import { OwnProviderSetting } from "@/components/polish/OwnProviderSetting";
import { SettingsPage } from "@/components/settings/settings-ui";
import { SectionIntro } from "@/components/discovery/SectionIntro";
import { IndicOutputField } from "@/components/sections/IndicOutputField";
import { SpokenPunctuationField } from "@/components/polish/SpokenPunctuationField";
import { VoiceCommandsField } from "@/components/polish/VoiceCommandsField";
import { LocalLightSetting } from "@/components/polish/LocalLightSetting";
import type { LocalLightStatus } from "@/types";
export function EnhancementsSection() {
  const readiness = useReadinessState();
  const { settings, updateSettings } = useSettings();
  const [providerSearch, setProviderSearch] = useState("");
  const [providerSetupOpen, setProviderSetupOpen] = useState(false);
  const [providerTab, setProviderTab] = useState<ProviderTab>("cloud");
  const [localLightStatus, setLocalLightStatus] = useState<LocalLightStatus | null>(null);

  const {
    enhancementOptions,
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
  } = usePolishSectionSettings({ settings, updateSettings });

  const {
    aiSettings,
    aiModelNeedsReselection,
    providers,
    providerApiKeys,
    agentCliStatus,
    agentCliProbing,
    showApiKeyModal,
    setShowApiKeyModal,
    showOpenAIConfig,
    setShowOpenAIConfig,
    openAIDefaultBaseUrl,
    setOpenAIDefaultBaseUrl,
    customModelName,
    setCustomModelName,
    selectedProvider,
    guidedSetupProvider,
    setGuidedSetupProvider,
    isLoading,
    setIsLoading,
    setProviderApiKeys,
    setAISettings,
    loadAISettings,
    probeAgentCli,
    handleRefreshAgentCli,
    handleToggleEnabled,
    handleSetupApiKey,
    handleApiKeySubmit,
    handleRemoveApiKey,
    handleSelectModel,
    handleSelectReasoning,
    handleToggleFastMode,
    getDisplayModels,
    isModelsLoading,
    getModels,
    fetchModels,
    getError,
  } = useAiProviderSettings({
    readinessAiReady: readiness?.ai_ready,
    settingsLoaded,
    onPolishEnabled: handlePolishEnabled,
    onModelSelected: () => setProviderSetupOpen(true),
    onEnabledModelSelected: handleEnabledModelSelected,
    onPolishToggled: handlePolishToggled,
    onActiveProviderCleared: handleActiveProviderCleared,
  });

  usePolishSettingsLoad({
    settingsLoaded,
    setSettingsLoaded,
    loadAISettings,
    loadEnhancementOptionsRef,
    loadWritingSettingsRef,
  });

  const isUsingCustomProvider = aiSettings.provider === "custom";
  const hasSelectedModel = Boolean(
    aiSettings.provider &&
    (aiSettings.model || isAgentCliProvider(aiSettings.provider)) &&
    (
      isAgentCliProvider(aiSettings.provider) ||
      isUsingCustomProvider ||
      providerApiKeys[aiSettings.provider]
    ),
  );
  const polishOn = aiSettings.enabled && hasSelectedModel;
  const normalizedFinalTextLanguage =
    settings?.transcription_task === "translate_to_english"
      ? "en"
      : (settings?.final_text_language ?? "same_as_transcript");
  const localLightCleanReady = Boolean(
    settingsLoaded &&
      !hasSelectedModel &&
      settings?.polish_keep_words !== true &&
      normalizedFinalTextLanguage === "same_as_transcript" &&
      localLightStatus?.supported &&
      localLightStatus.enabled &&
      localLightStatus.state.state === "ready",
  );
  const localCleanActive = localLightCleanReady && enhancementOptions.preset === "CleanDictation";
  const polishOutcome: PolishOutcome | null = settingsLoaded ? (polishOn || localCleanActive ? "on" : "off") : null;
  const showAiModelReselectionNotice =
    aiModelNeedsReselection && aiSettings.enabled && !aiSettings.model;
  const effectiveFinalTextLanguage =
    enhancementOptions.preset === "PersonalDictation"
      ? "same_as_transcript"
      : normalizedFinalTextLanguage;
  const selectedDisplayModel = getDisplayModels(aiSettings.provider).find(
    (model) => model.id === aiSettings.model,
  );
  const activeModelName = isUsingCustomProvider
    ? customModelName
    : !aiSettings.model && isAgentCliProvider(aiSettings.provider)
      ? AGENT_CLI_DEFAULT_LABEL
      : shortModelName(aiSettings.model, selectedDisplayModel?.name);
  const activeProviderName =
    providers.find((p) => p.id === aiSettings.provider)?.name || aiSettings.provider;
  const activeReasoningLevels = agentCliStatus[aiSettings.provider]?.reasoningLevels ?? [];
  const activeReasoningName =
    isAgentCliProvider(aiSettings.provider) && activeReasoningLevels.length > 0
      ? formatAgentCliReasoning(
          aiSettings.provider,
          aiSettings.reasoningByProvider[aiSettings.provider] ??
            defaultAgentCliReasoning(aiSettings.provider),
        )
      : "";

  const openProviderSetup = useCallback(() => {
    setProviderTab(isAgentCliProvider(aiSettings.provider) ? "local" : "cloud");
    setProviderSearch("");
    setProviderSetupOpen(true);
  }, [aiSettings.provider]);

  const showGuidedSetup = settingsLoaded && !hasSelectedModel;
  useEffect(() => {
    if (!providerSetupOpen || providerTab !== "local") return;

    for (const candidate of providers) {
      if (!isAgentCliProvider(candidate.id)) continue;
      if (!agentCliStatus[candidate.id]) {
        void probeAgentCli(candidate.id, false);
      }
    }
  }, [agentCliStatus, providerSetupOpen, probeAgentCli, providerTab, providers]);

  return (
    <div className="h-full min-h-0 min-w-0 flex flex-col overflow-x-hidden">
      <SettingsPage className="gap-[18px]">
        <EnhancementsHeader outcome={polishOutcome} />
        <SectionIntro art="polish" line="Choose a default writing style and customize it for individual apps." />
        <OwnProviderSetting
          enabled={aiSettings.enabled}
          hasSelectedModel={hasSelectedModel}
          providerName={activeProviderName}
          modelName={activeModelName}
          reasoningName={activeReasoningName}
          connectionLabel={isAgentCliProvider(aiSettings.provider) ? "Local agent"
            : isUsingCustomProvider ? "Custom connection" : "API key connected"}
          onCheckedChange={handleToggleEnabled}
          onOpenProviderSetup={openProviderSetup}
        />
        <EnhancementSettings
          preset={enhancementOptions.preset}
          finalTextLanguage={effectiveFinalTextLanguage}
          writingSettings={writingSettings}
          aiFormattingEnabled={polishOn}
          cleanDictationEnabled={localLightCleanReady}
          writingSettingsDisabled={!settingsLoaded}
          onPresetChange={(preset) => void persistEnhancementOptions({ preset })}
          onFinalTextLanguageChange={handleFinalTextLanguageChange}
          onWritingSettingsChange={handleWritingSettingsChange}
          behaviorControls={<>
            <IndicOutputField
              speechLanguage={settings?.speech_language}
              disabled={!settingsLoaded}
              ownPolish={polishOn}
            />
            <KeepWordsSetting checked={settings?.polish_keep_words ?? false}
              onCheckedChange={(checked) => void updateSettings({ polish_keep_words: checked })} />
            <LearnedToneSetting enabled={settings?.learned_tone_enabled ?? false}
              keepWords={settings?.polish_keep_words ?? false}
              onEnabledChange={(checked) => void Promise.resolve(updateSettings({ learned_tone_enabled: checked }, { publishAfterSave: true }))
                .catch(() => { toast.error("Couldn’t save the learned tone setting."); })} />
            <PolishContextSetting checked={settings?.polish_context_enabled ?? true}
              onCheckedChange={(checked) => void updateSettings({ polish_context_enabled: checked })} />
          </>}
        />
        <section aria-labelledby="offline-dictation-tools" className="space-y-3">
          <h2 id="offline-dictation-tools" className="text-sm font-semibold">Offline dictation tools</h2>
          <SpokenPunctuationField
            enabled={writingSettings.spoken_punctuation}
            disabled={!settingsLoaded}
            onChange={(spoken_punctuation) => handleWritingSettingsChange({ spoken_punctuation })}
          />
          <VoiceCommandsField
            enabled={writingSettings.editing_commands}
            disabled={!settingsLoaded}
            onChange={(editing_commands) => handleWritingSettingsChange({ editing_commands })}
          />
          <LocalLightSetting onStatusChange={setLocalLightStatus} />
        </section>
      </SettingsPage>

      <ProviderSetupDialog
        open={providerSetupOpen}
        onOpenChange={setProviderSetupOpen}
        aiSettings={aiSettings}
        providers={providers}
        providerApiKeys={providerApiKeys}
        agentCliStatus={agentCliStatus}
        agentCliProbing={agentCliProbing}
        customModelName={customModelName}
        guidedSetupProvider={guidedSetupProvider}
        setGuidedSetupProvider={setGuidedSetupProvider}
        isModelsLoading={isModelsLoading}
        getModels={getModels}
        fetchModels={(providerId) => void fetchModels(providerId)}
        getError={getError}
        getDisplayModels={getDisplayModels}
        showGuidedSetup={showGuidedSetup}
        showAiModelReselectionNotice={showAiModelReselectionNotice}
        providerTab={providerTab}
        setProviderTab={setProviderTab}
        providerSearch={providerSearch}
        setProviderSearch={setProviderSearch}
        onSelectModel={handleSelectModel}
        onSelectReasoning={handleSelectReasoning}
        onToggleFastMode={handleToggleFastMode}
        onRefreshAgentCli={handleRefreshAgentCli}
        onSetupApiKey={handleSetupApiKey}
        onRemoveApiKey={handleRemoveApiKey}
      />

      <EnhancementsProviderModals
        showApiKeyModal={showApiKeyModal}
        setShowApiKeyModal={setShowApiKeyModal}
        setGuidedSetupProvider={setGuidedSetupProvider}
        handleApiKeySubmit={handleApiKeySubmit}
        selectedProvider={selectedProvider}
        isLoading={isLoading}
        setIsLoading={setIsLoading}
        showOpenAIConfig={showOpenAIConfig}
        setShowOpenAIConfig={setShowOpenAIConfig}
        openAIDefaultBaseUrl={openAIDefaultBaseUrl}
        setOpenAIDefaultBaseUrl={setOpenAIDefaultBaseUrl}
        customModelName={customModelName}
        setCustomModelName={setCustomModelName}
        aiSettings={aiSettings}
        setAISettings={setAISettings}
        setProviderApiKeys={setProviderApiKeys}
      />
    </div>
  );
}
