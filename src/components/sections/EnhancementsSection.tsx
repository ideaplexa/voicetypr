import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { EnhancementSettings } from "@/components/EnhancementSettings";
import { AgentNoteSetting } from "@/components/polish/AgentNoteSetting";
import { EnhancementsHeader } from "@/components/polish/EnhancementsHeader";
import { EnhancementsProviderModals } from "@/components/polish/EnhancementsProviderModals";
import { KeepWordsSetting } from "@/components/polish/KeepWordsSetting";
import { LearnedToneSetting } from "@/components/polish/LearnedToneSetting";
import { LocalLightSetting } from "@/components/polish/LocalLightSetting";
import { OwnProviderSetting, type PolishProviderStatus } from "@/components/polish/OwnProviderSetting";
import { PolishContextSetting } from "@/components/polish/PolishContextSetting";
import { PolishDisclosure } from "@/components/polish/PolishDisclosure";
import { PolishEmptyState } from "@/components/polish/PolishEmptyState";
import { AppRulesCard } from "@/components/polish/AppRulesCard";
import { ProviderSetupDialog } from "@/components/polish/ProviderSetupDialog";
import {
  AGENT_CLI_DEFAULT_LABEL,
  defaultAgentCliReasoning,
  formatAgentCliReasoning,
  isAgentCliProvider,
  shortModelName,
} from "@/components/polish/agentCli";
import { getAgentCliProbeState } from "@/components/polish/agentCli";
import { useOnDeviceProviders } from "@/components/polish/useOnDeviceProviders";
import { useAiProviderSettings, type ProviderTab } from "@/components/polish/useAiProviderSettings";
import { usePolishSectionSettings } from "@/components/polish/usePolishSectionSettings";
import { usePolishSettingsLoad } from "@/components/polish/usePolishSettingsLoad";
import { SettingsPage } from "@/components/settings/settings-ui";
import { useReadinessState } from "@/contexts/ReadinessContext";
import { blockedNotice, useEnterprisePolicy } from "@/hooks/useEnterprisePolicy";
import { useSettings } from "@/contexts/SettingsContext";
import type { LocalLightStatus } from "@/types";
import { presetRequiresAiFormatting } from "@/types/ai";

export function EnhancementsSection() {
  const readiness = useReadinessState();
  const { policy, loaded: policyLoaded } = useEnterprisePolicy();
  const cloudBlocked = policy.disable_cloud_polish ? blockedNotice(policy) : undefined;
  const { settings, updateSettings } = useSettings();
  const [providerSearch, setProviderSearch] = useState("");
  const [providerSetupOpen, setProviderSetupOpen] = useState(false);
  const [providerTab, setProviderTab] = useState<ProviderTab>("cloud");
  const [localLightStatus, setLocalLightStatus] = useState<LocalLightStatus | null>(null);

  const {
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
    handleRememberModel,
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
    providerSetupOpen,
    cloudPolishBlocked: policy.disable_cloud_polish,
    policyLoaded,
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
  const onDeviceProviders = useOnDeviceProviders(
    JSON.stringify([aiSettings.provider, aiSettings.model, providerApiKeys, openAIDefaultBaseUrl, showOpenAIConfig]),
  );
  // Dictation refuses this provider, so nothing that depends on it can be on.
  const providerBlocked = Boolean(
    cloudBlocked &&
      hasSelectedModel &&
      onDeviceProviders &&
      !onDeviceProviders.includes(aiSettings.provider),
  );
  const polishOn = aiSettings.enabled && hasSelectedModel && !providerBlocked;
  const normalizedFinalTextLanguage =
    settings?.transcription_task === "translate_to_english"
      ? "en"
      : (settings?.final_text_language ?? "same_as_transcript");
  const localLightCompatible = Boolean(
    settingsLoaded &&
      !hasSelectedModel &&
      settings?.polish_keep_words !== true &&
      normalizedFinalTextLanguage === "same_as_transcript" &&
      localLightStatus?.supported &&
      localLightStatus.state.state === "ready",
  );
  const localLightCleanReady = Boolean(localLightCompatible && localLightStatus?.enabled);
  const localCleanActive = localLightCleanReady && enhancementOptions.preset === "CleanDictation";
  const polishActive = enhancementOptions.preset !== "PersonalDictation" && (polishOn || localCleanActive);
  const masterPolishOn = settingsLoaded && polishActive;
  const localLightInstalled = Boolean(
    localLightStatus && ["ready", "needs_repair"].includes(localLightStatus.state.state),
  );
  const hasPolishConnection = Boolean(aiSettings.provider) || localLightInstalled;
  const showEmptyState = settingsLoaded && !hasPolishConnection;
  const showAiModelReselectionNotice =
    aiModelNeedsReselection && aiSettings.enabled && !aiSettings.model;
  const effectiveFinalTextLanguage = polishActive
    ? normalizedFinalTextLanguage
    : "same_as_transcript";
  const selectedDisplayModel = getDisplayModels(aiSettings.provider).find(
    (model) => model.id === aiSettings.model,
  );
  const activeModelName = isUsingCustomProvider
    ? customModelName
    : !aiSettings.model && isAgentCliProvider(aiSettings.provider)
      ? AGENT_CLI_DEFAULT_LABEL
      : shortModelName(aiSettings.model, selectedDisplayModel?.name);
  const activeProviderName =
    providers.find((provider) => provider.id === aiSettings.provider)?.name || aiSettings.provider;
  const activeReasoningLevels = agentCliStatus[aiSettings.provider]?.reasoningLevels ?? [];
  const activeReasoningName =
    isAgentCliProvider(aiSettings.provider) && activeReasoningLevels.length > 0
      ? formatAgentCliReasoning(
          aiSettings.provider,
          aiSettings.reasoningByProvider[aiSettings.provider] ??
            defaultAgentCliReasoning(aiSettings.provider),
        )
      : "";
  const usingLocalLight = !hasSelectedModel && localLightInstalled;
  const agentProbeState = agentCliStatus[aiSettings.provider]
    ? getAgentCliProbeState(agentCliStatus[aiSettings.provider])
    : null;
  const providerStatus: PolishProviderStatus = providerBlocked
    ? "blocked"
    : usingLocalLight
    ? localLightStatus?.state.state === "ready" && localLightStatus.enabled
      ? "ready"
      : localLightStatus?.state.state === "needs_repair"
        ? "problem"
        : "needs_setup"
    : !hasSelectedModel || showAiModelReselectionNotice
      ? "needs_setup"
      : agentProbeState === "outdated"
        ? "update_required"
        : agentProbeState && agentProbeState !== "ready"
          ? "problem"
          : "ready";

  const openProviderSetup = useCallback(() => {
    setProviderTab(isAgentCliProvider(aiSettings.provider) ? "local" : "cloud");
    setProviderSearch("");
    setProviderSetupOpen(true);
  }, [aiSettings.provider]);

  const handleMasterPolishChange = useCallback(async (enabled: boolean) => {
    if (providerBlocked) return;
    if (enabled) {
      if (hasSelectedModel) {
        await handleToggleEnabled(true);
      } else if (localLightCompatible) {
        if (localLightStatus && !localLightStatus.enabled) {
          try {
            setLocalLightStatus(await invoke<LocalLightStatus>("set_local_light_enabled", { enabled: true }));
          } catch {
            toast.error("Couldn’t turn on Local Light.");
            return;
          }
        }
        await persistEnhancementOptions({ preset: "CleanDictation" });
      } else {
        openProviderSetup();
      }
      return;
    }

    if (hasSelectedModel) {
      await handleToggleEnabled(false);
    } else if (localLightCleanReady) {
      await persistEnhancementOptions({ preset: "PersonalDictation" });
    }
  }, [
    hasSelectedModel,
    handleToggleEnabled,
    localLightCleanReady,
    localLightCompatible,
    localLightStatus,
    openProviderSetup,
    persistEnhancementOptions,
    providerBlocked,
  ]);

  const showGuidedSetup = settingsLoaded && !hasSelectedModel;
  useEffect(() => {
    if (!policyLoaded || policy.disable_cloud_polish) return;
    if (isAgentCliProvider(aiSettings.provider) && !agentCliStatus[aiSettings.provider] && !agentCliProbing[aiSettings.provider]) {
      void probeAgentCli(aiSettings.provider, false);
    }
    if (!providerSetupOpen || providerTab !== "local") return;

    for (const candidate of providers) {
      if (!isAgentCliProvider(candidate.id)) continue;
      if (!agentCliStatus[candidate.id] && !agentCliProbing[candidate.id]) {
        void probeAgentCli(candidate.id, false);
      }
    }
  }, [
    aiSettings.provider,
    agentCliProbing,
    agentCliStatus,
    policy.disable_cloud_polish,
    policyLoaded,
    providerSetupOpen,
    probeAgentCli,
    providerTab,
    providers,
  ]);

  const localLightControl = <LocalLightSetting onStatusChange={setLocalLightStatus} />;
  return (
    <div className="h-full min-h-0 min-w-0 flex flex-col overflow-x-hidden">
      <SettingsPage className="gap-4">
        <EnhancementsHeader
          enabled={masterPolishOn}
          disabled={!settingsLoaded || isLoading || providerBlocked}
          onCheckedChange={(enabled) => void handleMasterPolishChange(enabled)}
        />
        {!settingsLoaded ? (
          <div aria-hidden className="h-[280px] rounded-[18px] border border-border bg-muted/30" />
        ) : showEmptyState ? (
          <>
            <PolishEmptyState onConnectAI={openProviderSetup} />
            <AppRulesCard
              rules={writingSettings.app_formatting_rules}
              onWritingSettingsChange={handleWritingSettingsChange}
              modeAvailable={(preset) => !presetRequiresAiFormatting(preset)}
            />
            {localLightControl}
          </>
        ) : (
          <>
            <EnhancementSettings
              providerRow={
                <>
                <OwnProviderSetting
                  providerId={hasSelectedModel ? aiSettings.provider : "local-light"}
                  providerName={hasSelectedModel ? activeProviderName : "Local Light"}
                  modelName={hasSelectedModel ? activeModelName : "On-device cleanup"}
                  reasoningName={hasSelectedModel ? activeReasoningName : ""}
                  connectionLabel={
                    hasSelectedModel
                      ? isAgentCliProvider(aiSettings.provider)
                        ? "App on this computer"
                        : isUsingCustomProvider
                          ? "Your server"
                          : "AI account"
                      : "On this computer"
                  }
                  status={providerStatus}
                  onOpenProviderSetup={openProviderSetup}
                />
                {providerBlocked ? (
                  <p role="status" className="px-4 pb-3 text-xs font-medium text-foreground">
                    {cloudBlocked}
                  </p>
                ) : null}
                </>
              }
              preset={polishActive ? enhancementOptions.preset : "PersonalDictation"}
              savedStyle={chosenStyle ?? aiSettings.savedStyle}
              finalTextLanguage={effectiveFinalTextLanguage}
              writingSettings={writingSettings}
              keepWordsRow={
                <KeepWordsSetting
                  checked={settings?.polish_keep_words ?? false}
                  onCheckedChange={(checked) => void updateSettings({ polish_keep_words: checked })}
                  disabled={providerBlocked}
                />
              }
              nearbyTextRow={
                <PolishContextSetting
                  checked={settings?.polish_context_enabled ?? true}
                  onCheckedChange={(checked) => void updateSettings({ polish_context_enabled: checked })}
                  disabled={providerBlocked}
                />
              }
              aiFormattingEnabled={polishOn}
              cleanDictationEnabled={localLightCleanReady}
              writingSettingsDisabled={!settingsLoaded}
              aiBlocked={providerBlocked}
              speechLanguage={settings?.speech_language}
              ownPolish={polishOn}
              onPresetChange={(preset) => void persistEnhancementOptions({ preset })}
              onFinalTextLanguageChange={handleFinalTextLanguageChange}
              onWritingSettingsChange={handleWritingSettingsChange}
            />
            <section className="overflow-hidden rounded-[14px] border border-border bg-card">
              <PolishDisclosure
                title="More options"
                subtitle="Learned tone, note for AI apps"
              >
                <div className="pt-1">
                  <LearnedToneSetting
                    enabled={settings?.learned_tone_enabled ?? false}
                    keepWords={settings?.polish_keep_words ?? false}
                    disabled={providerBlocked}
                    onEnabledChange={(checked) => void Promise.resolve(updateSettings({ learned_tone_enabled: checked }, { publishAfterSave: true }))
                      .catch(() => { toast.error("Couldn’t save the learned tone setting."); })}
                  />
                  <AgentNoteSetting
                    value={writingSettings.agent_note}
                    disabled={!settingsLoaded}
                    onChange={handleWritingSettingsChange}
                  />
                </div>
              </PolishDisclosure>
            </section>
            {localLightControl}
          </>
        )}
      </SettingsPage>

      <ProviderSetupDialog
        open={providerSetupOpen}
        onOpenChange={setProviderSetupOpen}
        aiSettings={{ ...aiSettings, onDeviceProviders }}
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
        blocked={cloudBlocked}
        providerTab={providerTab}
        setProviderTab={setProviderTab}
        providerSearch={providerSearch}
        setProviderSearch={setProviderSearch}
        onSelectModel={handleSelectModel}
        onRememberModel={handleRememberModel}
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
