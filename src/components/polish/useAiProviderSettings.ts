import { recordEvent } from "@/lib/observability";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { useCallback, useEffect, useRef, useState } from "react";
import type { AISettings } from "@/types/ai";
import type {
  AiProvider,
  AIProviderConfig,
  AIProviderModel,
  AgentCliProbe,
} from "@/types/providers";
import { toProviderConfig } from "@/types/providers";
import { useAllProviderModels } from "@/hooks/useProviderModels";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { getApiKey, hasApiKey, removeApiKey, saveApiKey } from "@/utils/keyring";
import { getErrorMessage } from "@/utils/error";
import { createLogger } from "@/lib/logger";
import {
  displayModelsForProvider,
  getAgentCliProbeState,
  isAgentCliProvider,
  isAgentCliReady,
  normalizeAISettings,
  type AISettingsResponse,
} from "./agentCli";
import { isNativeProvider } from "./nativeProvider";
import {
  fetchPersistedNativeReasoning,
  mergePersistedReasoning,
  resolveFastRecommendedModel,
  syncPersistedNativeReasoning,
} from "./fastPathDefaults";
import { useNativeFastModeUnavailable } from "./useNativeFastModeUnavailable";

const log = createLogger("enhancements");

export type ProviderTab = "cloud" | "local";

export interface UseAiProviderSettingsOptions {
  readinessAiReady: boolean | undefined;
  settingsLoaded: boolean;
  /** The provider dialog is open, so every provider's models are needed. */
  providerSetupOpen?: boolean;
  cloudPolishBlocked?: boolean;
  policyLoaded?: boolean;
  /** Flip the formatting preset after Polish turns on (preset → CleanDictation). */
  onPolishEnabled: () => Promise<void>;
  onModelSelected: () => void;
  onEnabledModelSelected: () => Promise<void>;
  onPolishToggled: (enabled: boolean) => Promise<void>;
  onActiveProviderCleared: () => Promise<void>;
}

export function useAiProviderSettings({
  readinessAiReady,
  settingsLoaded,
  providerSetupOpen = false,
  cloudPolishBlocked = false,
  policyLoaded = true,
  onPolishEnabled,
  onModelSelected,
  onEnabledModelSelected,
  onPolishToggled,
  onActiveProviderCleared,
}: UseAiProviderSettingsOptions) {
  const {
    fetchModels,
    getModels,
    isLoading: isModelsLoading,
    getError,
    clearModels,
  } = useAllProviderModels();

  const [aiSettings, setAISettings] = useState<AISettings>({
    enabled: false,
    provider: "",
    model: "",
    hasApiKey: false,
    modelsByProvider: {},
    reasoningByProvider: {},
    fastModeByProvider: {},
  });
  const [aiModelNeedsReselection, setAiModelNeedsReselection] = useState(false);
  const [providers, setProviders] = useState<AIProviderConfig[]>([]);
  const [providerApiKeys, setProviderApiKeys] = useState<Record<string, boolean>>({});
  // Per-provider executable-resolution result for local agent CLIs.
  const [agentCliStatus, setAgentCliStatus] = useState<Record<string, AgentCliProbe>>({});
  const [agentCliProbing, setAgentCliProbing] = useState<Record<string, boolean>>({});
  const agentCliProbingRef = useRef<Map<string, object>>(new Map());
  const policyGateRef = useRef({ policyLoaded, cloudPolishBlocked });
  useEffect(() => { policyGateRef.current = { policyLoaded, cloudPolishBlocked }; }, [policyLoaded, cloudPolishBlocked]);
  const providerSelectionGenRef = useRef(0);

  const [showApiKeyModal, setShowApiKeyModal] = useState(false);
  const [showOpenAIConfig, setShowOpenAIConfig] = useState(false);
  const [openAIDefaultBaseUrl, setOpenAIDefaultBaseUrl] = useState("https://api.openai.com/v1");
  const [customModelName, setCustomModelName] = useState<string>("");
  const [selectedProvider, setSelectedProvider] = useState<string>("");
  const [guidedSetupProvider, setGuidedSetupProvider] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState(false);

  const probeAgentCli = useCallback(
    async (
      providerId: string,
      refresh: boolean,
      signal?: AbortSignal,
    ): Promise<AgentCliProbe | null> => {
      if (signal?.aborted) return null;
      if (agentCliProbingRef.current.has(providerId)) return null;
      if (policyGateRef.current.cloudPolishBlocked) return null;
      const attempt = {};
      agentCliProbingRef.current.set(providerId, attempt);
      setAgentCliProbing((prev) => ({ ...prev, [providerId]: true }));
      const release = () => {
        if (agentCliProbingRef.current.get(providerId) !== attempt) return;
        agentCliProbingRef.current.delete(providerId);
        setAgentCliProbing((prev) => ({ ...prev, [providerId]: false }));
      };
      signal?.addEventListener("abort", release, { once: true });
      try {
        const probe = await invoke<AgentCliProbe>("probe_agent_cli", {
          provider: providerId,
          refresh,
        });
        if (signal?.aborted) return null;
        const ready = isAgentCliReady(probe);
        setAgentCliStatus((prev) => ({ ...prev, [providerId]: probe }));
        setProviderApiKeys((prev) => ({ ...prev, [providerId]: ready }));
        return probe;
      } catch (error) {
        if (signal?.aborted) return null;
        log.error(`Failed to probe ${providerId} CLI:`, error);
        return null;
      } finally {
        signal?.removeEventListener("abort", release);
        release();
      }
    },
    [],
  );

  const loadAISettings = useCallback(
    async (signal?: AbortSignal) => {
      if (signal?.aborted) return null;
      try {
        const listedProviders = (await invoke<AiProvider[]>("list_ai_providers")).map(
          toProviderConfig,
        );
        if (signal?.aborted) return null;
        setProviders(listedProviders);

        const loadedAISettingsResponse = await invoke<AISettingsResponse>("get_ai_settings");
        if (signal?.aborted) return null;
        const loadedAISettings = normalizeAISettings(loadedAISettingsResponse);
        const customModel =
          loadedAISettings.modelsByProvider.custom ||
          (loadedAISettings.provider === "custom" ? loadedAISettings.model : "");
        if (customModel) {
          setCustomModelName(customModel);
        }
        setAiModelNeedsReselection(Boolean(loadedAISettingsResponse.aiModelNeedsReselection));
        setAISettings(loadedAISettings);

        if (isAgentCliProvider(loadedAISettings.provider) && policyGateRef.current.policyLoaded && !policyGateRef.current.cloudPolishBlocked) {
          void probeAgentCli(loadedAISettings.provider, false, signal);
        }

        const keyStatus: Record<string, boolean> = {};
        const keyTasks: Promise<void>[] = [];
        for (const { id: providerId } of listedProviders) {
          if (isAgentCliProvider(providerId)) continue;
          keyTasks.push(
            (async () => {
              let isConfigured = await hasApiKey(providerId);
              if (signal?.aborted) return;

              if ((providerId === "custom" || providerId === "openai") && !isConfigured) {
                try {
                  const providerSettings = normalizeAISettings(
                    await invoke<AISettingsResponse>("get_ai_settings_for_provider", {
                      provider: providerId,
                    }),
                  );
                  isConfigured = providerSettings.hasApiKey;
                } catch (error) {
                  if (signal?.aborted) return;
                  log.error(`Failed to resolve ${providerId} provider readiness:`, error);
                }
              }

              if (signal?.aborted) return;
              keyStatus[providerId] = isConfigured;
              if (isConfigured) {
                try {
                  const apiKey = await getApiKey(providerId);
                  if (signal?.aborted) return;
                  if (apiKey) {
                    await invoke("cache_ai_api_key", {
                      args: { provider: providerId, apiKey },
                    });
                  }
                } catch (error) {
                  if (signal?.aborted) return;
                  log.error(`Failed to cache ${providerId} API key:`, error);
                }
              }
            })(),
          );
        }
        await Promise.all(keyTasks);
        if (signal?.aborted) return null;
        setProviderApiKeys((prev) => ({ ...prev, ...keyStatus }));

        if (
          readinessAiReady &&
          loadedAISettings.provider &&
          !isAgentCliProvider(loadedAISettings.provider)
        ) {
          setProviderApiKeys((prev) => ({
            ...prev,
            [loadedAISettings.provider]: true,
          }));
        }

        try {
          const customConfig = await invoke<{ baseUrl: string }>("get_openai_config");
          if (signal?.aborted) return null;
          setOpenAIDefaultBaseUrl(customConfig.baseUrl || "https://api.openai.com/v1");
        } catch (error) {
          if (signal?.aborted) return null;
          log.error("Failed to load custom config:", error);
        }

        if (signal?.aborted) return null;
        // Only the active provider's models are shown before the dialog opens.
        const active = listedProviders.find(({ id }) => id === loadedAISettings.provider);
        if (active && !active.isCustom && !isAgentCliProvider(active.id)) {
          void fetchModels(active.id, signal);
        }

        return loadedAISettings;
      } catch (error) {
        if (signal?.aborted) return null;
        log.error("Failed to load AI settings:", error);
        return null;
      }
    },
    [readinessAiReady, fetchModels, probeAgentCli],
  );

  const handleRefreshAgentCli = useCallback(
    async (provider: AIProviderConfig) => {
      const probe = await probeAgentCli(provider.id, true);
      if (!probe) {
        toast.info(`${provider.name}: status refresh failed. Your previous selection was kept.`);
        return;
      }

      const state = getAgentCliProbeState(probe);
      if (state === "ready") {
        // The CLI account behind the binary can change outside the app, so the
        // picker must reload models (populated or default-only cache) from the
        // probed installation instead of trusting the pre-refresh cache.
        await fetchModels(provider.id, undefined, { force: true });
        toast.success(`${provider.name}: installed`);
      } else if (state === "outdated") {
        toast.info(`${provider.name}: update required. Copy the update command from the provider row.`);
      } else if (state === "missing") {
        toast.info(
          `${provider.name}: install it, then Refresh. Restart Voicetypr if you just installed it.`,
        );
      } else if (state === "unsafe_launcher") {
        toast.info(`${provider.name}: install a compatible launcher, then Refresh.`);
      } else {
        toast.info(`${provider.name}: status unavailable. Try Refresh again.`);
      }
    },
    [probeAgentCli, fetchModels],
  );

  const requestedModelsRef = useRef(new Set<string>());
  useEffect(() => {
    if (!providerSetupOpen) {
      requestedModelsRef.current.clear();
      return;
    }
    for (const provider of providers) {
      if (provider.isCustom || isAgentCliProvider(provider.id)) continue;
      if (requestedModelsRef.current.has(provider.id) || getModels(provider.id).length > 0) continue;
      requestedModelsRef.current.add(provider.id);
      void fetchModels(provider.id);
    }
  }, [providerSetupOpen, providers, getModels, fetchModels]);

  useTauriEvent("ai-ready", async () => {
    if (!settingsLoaded) return;
    const loadedAISettings = normalizeAISettings(
      await invoke<AISettingsResponse>("get_ai_settings"),
    );
    setAISettings(loadedAISettings);
    if (loadedAISettings.provider && !isAgentCliProvider(loadedAISettings.provider)) {
      setProviderApiKeys((prev) => ({ ...prev, [loadedAISettings.provider]: true }));
    }
  });

  // A saved key says nothing about which provider is active or whether Polish
  // is on, so both come from the backend as they are.
  useTauriEvent<{ provider?: string }>("api-key-saved", async ({ provider }) => {
    setAISettings(
      normalizeAISettings(await invoke<AISettingsResponse>("get_ai_settings")),
    );
    if (provider) setProviderApiKeys((prev) => ({ ...prev, [provider]: true }));
  });

  useTauriEvent<{ provider: string }>("api-key-removed", async ({ provider }) => {
    let providerStillConfigured = false;
    if (provider === "custom" || provider === "openai") {
      try {
        providerStillConfigured = normalizeAISettings(
          await invoke<AISettingsResponse>("get_ai_settings_for_provider", { provider }),
        ).hasApiKey;
      } catch (error) {
        log.error(`Failed to refresh ${provider} provider readiness after key removal:`, error);
      }
    }
    setProviderApiKeys((prev) => ({ ...prev, [provider]: providerStillConfigured }));
    clearModels(provider);
    requestedModelsRef.current.delete(provider);

    if (aiSettings.provider !== provider || providerStillConfigured) return;
    setAISettings((prev) => ({
      ...prev,
      enabled: false,
      provider: "",
      model: "",
      hasApiKey: false,
      savedStyle: null,
    }));
    await invoke("update_ai_settings", { enabled: false, provider: "", model: "" });
    await onActiveProviderCleared();
  });

  useTauriEvent<boolean>("ai-enabled-changed", (enabled) => {
    setAISettings((prev) => ({ ...prev, enabled }));
    if (enabled) void syncPersistedNativeReasoning(aiSettings.provider, setAISettings);
  });

  useNativeFastModeUnavailable(setAISettings);

  const getDisplayModels = useCallback(
    (providerId: string): AIProviderModel[] =>
      displayModelsForProvider(providerId, getModels(providerId), agentCliStatus[providerId]),
    [agentCliStatus, getModels],
  );

  const enablePolishForProviderModel = async (
    providerId: string,
    modelId: string,
    modelsByProvider: Record<string, string>,
  ) => {
    await invoke("update_ai_settings", {
      enabled: true,
      provider: providerId,
      model: modelId,
    });
    const persistedReasoning = await fetchPersistedNativeReasoning(providerId);

    setAISettings((prev) => {
      const nextModelsByProvider = { ...prev.modelsByProvider, ...modelsByProvider };
      if (modelId || isAgentCliProvider(providerId)) nextModelsByProvider[providerId] = modelId;
      else delete nextModelsByProvider[providerId];
      return {
        ...prev,
        enabled: true,
        provider: providerId,
        model: modelId,
        hasApiKey: true,
        modelsByProvider: nextModelsByProvider,
        reasoningByProvider: mergePersistedReasoning(prev.reasoningByProvider, providerId, persistedReasoning),
      };
    });
    setProviderApiKeys((prev) => ({ ...prev, [providerId]: true }));
    setAiModelNeedsReselection(false);
    await onPolishEnabled();
  };

  const enableGuidedProvider = async (
    providerId: string,
    modelsByProvider: Record<string, string>,
  ) => {
    const recommendedModel = await resolveFastRecommendedModel(
      providerId,
      getDisplayModels,
      fetchModels,
    );
    if (!recommendedModel) {
      toast.info("Key saved. Choose a model, then Use this provider.");
      return false;
    }
    await enablePolishForProviderModel(providerId, recommendedModel.id, modelsByProvider);
    toast.success("Polish on");
    return true;
  };

  const handleToggleEnabled = async (enabled: boolean) => {
    const hasActiveProviderKey = Boolean(providerApiKeys[aiSettings.provider]);

    if (
      enabled &&
      (!hasActiveProviderKey || (!aiSettings.model && !isAgentCliProvider(aiSettings.provider)))
    ) {
      toast.error("Polish is not set up yet. Connect an AI to turn it on.");
      return;
    }

    try {
      await invoke("update_ai_settings", {
        enabled,
        provider: aiSettings.provider,
        model: aiSettings.model,
      });
      const persistedReasoning = enabled ? await fetchPersistedNativeReasoning(aiSettings.provider) : undefined;

      recordEvent({ name: "quick_setting_changed", properties: { setting: "polish", source: "app" } });
      setAISettings((prev) => ({
        ...prev,
        enabled,
        reasoningByProvider: mergePersistedReasoning(prev.reasoningByProvider, aiSettings.provider, persistedReasoning),
      }));

      await onPolishToggled(enabled);

      toast.success(enabled ? "Polish on" : "Polish off");
    } catch (error) {
      const message = getErrorMessage(error, "Failed to update Polish");
      toast.error(message);
    }
  };

  const handleSetupApiKey = async (providerId: string) => {
    setSelectedProvider(providerId);

    if (providerId === "custom") {
      try {
        const [savedConfig, providerSettingsResponse] = await Promise.all([
          invoke<{ baseUrl: string }>("get_openai_config"),
          invoke<AISettingsResponse>("get_ai_settings_for_provider", {
            provider: providerId,
          }),
        ]);
        const providerSettings = normalizeAISettings(providerSettingsResponse);
        setOpenAIDefaultBaseUrl(savedConfig.baseUrl || "https://api.openai.com/v1");
        if (providerSettings.model) {
          setCustomModelName(providerSettings.model);
        }
      } catch (error) {
        log.error("Failed to load custom config:", error);
      }
      setShowOpenAIConfig(true);
    } else {
      setShowApiKeyModal(true);
    }
  };

  const handleApiKeySubmit = async (apiKey: string) => {
    setIsLoading(true);
    try {
      const trimmedKey = apiKey.trim();
      await saveApiKey(selectedProvider, trimmedKey);
      const providerSettings = normalizeAISettings(
        await invoke<AISettingsResponse>("get_ai_settings_for_provider", {
          provider: selectedProvider,
        }),
      );
      const rememberedModel = providerSettings.model || "";
      const modelsByProvider = {
        ...providerSettings.modelsByProvider,
        ...(rememberedModel ? { [selectedProvider]: rememberedModel } : {}),
      };
      const shouldAutoEnable = guidedSetupProvider === selectedProvider;

      setProviderApiKeys((prev) => ({ ...prev, [selectedProvider]: true }));

      setAISettings((prev) => ({
        ...prev,
        modelsByProvider: { ...prev.modelsByProvider, ...modelsByProvider },
      }));

      if (shouldAutoEnable) {
        await enableGuidedProvider(selectedProvider, modelsByProvider);
      } else if (selectedProvider === aiSettings.provider) {
        setAISettings((prev) => ({ ...prev, hasApiKey: true }));
        toast.success("API key updated");
      } else {
        // Only the key was saved: the active provider keeps polishing.
        toast.success("API key saved", {
          action: {
            label: "Use this provider",
            onClick: () => void selectModelRef.current(selectedProvider, rememberedModel, { autoDefault: true }),
          },
        });
      }

      setShowApiKeyModal(false);
      setGuidedSetupProvider(null);
      if (getModels(selectedProvider).length === 0) void fetchModels(selectedProvider);
    } finally {
      setIsLoading(false);
    }
  };

  const handleRemoveApiKey = async (providerId: string) => {
    try {
      await removeApiKey(providerId);
      clearModels(providerId);
      toast.success("API key removed");
    } catch (error) {
      const message = getErrorMessage(error, "Failed to remove API key");
      toast.error(message);
    }
  };

  const handleSelectModel = async (
    providerId: string, modelId: string,
    options?: { autoDefault?: boolean },
  ) => {
    const selectionGen = ++providerSelectionGenRef.current;
    const selectionIsCurrent = () => providerSelectionGenRef.current === selectionGen;
    try {
      const hasKey = providerApiKeys[providerId];
      const shouldEnable = hasKey ? aiSettings.enabled : false;
      if (options?.autoDefault && !modelId) {
        if (!selectionIsCurrent()) return;
        const recommended = await resolveFastRecommendedModel(providerId, getDisplayModels, fetchModels);
        if (!selectionIsCurrent()) return;
        modelId = recommended?.id ?? "";
        if (!modelId && !isAgentCliProvider(providerId)) {
          toast.error("Choose a model for this provider first.");
          return;
        }
      }

      if (!selectionIsCurrent()) return;
      await invoke("update_ai_settings", {
        enabled: shouldEnable,
        provider: providerId,
        model: modelId,
      });
      if (!selectionIsCurrent()) return;
      const persistedReasoning = shouldEnable ? await fetchPersistedNativeReasoning(providerId) : undefined;
      if (!selectionIsCurrent()) return;

      setAISettings((prev) => {
        const nextModelsByProvider = { ...prev.modelsByProvider };
        if (modelId || isAgentCliProvider(providerId)) nextModelsByProvider[providerId] = modelId;
        else delete nextModelsByProvider[providerId];

        return {
          ...prev,
          enabled: shouldEnable,
          provider: providerId,
          model: modelId,
          hasApiKey: hasKey,
          modelsByProvider: nextModelsByProvider,
          reasoningByProvider: mergePersistedReasoning(prev.reasoningByProvider, providerId, persistedReasoning),
        };
      });
      setAiModelNeedsReselection(false);
      onModelSelected();
      if (shouldEnable) {
        await onEnabledModelSelected();
        if (!selectionIsCurrent()) return;
      }

      toast.success("Model selected");
    } catch (error) {
      const message = getErrorMessage(error, "Failed to select model");
      toast.error(message);
    }
  };

  // The key-saved toast outlives the render it came from.
  const selectModelRef = useRef(handleSelectModel);
  useEffect(() => {
    selectModelRef.current = handleSelectModel;
  });

  /** Saves a provider's model without making it active; only "Use" does that. */
  const handleRememberModel = async (providerId: string, modelId: string) => {
    try {
      await invoke("get_ai_settings_for_provider", {
        provider: providerId,
        rememberModel: modelId,
      });
      setAISettings((prev) => ({
        ...prev,
        modelsByProvider: { ...prev.modelsByProvider, [providerId]: modelId },
      }));
      toast.success("Model saved");
    } catch (error) {
      toast.error(getErrorMessage(error, "Failed to save the model"));
    }
  };

  const handleSelectReasoning = async (providerId: string, reasoning: string) => {
    const native = isNativeProvider(providerId);
    try {
      await invoke(native ? "update_native_ai_reasoning" : "update_agent_cli_reasoning", {
        provider: providerId,
        reasoning,
      });
      setAISettings((prev) => ({
        ...prev,
        reasoningByProvider: {
          ...prev.reasoningByProvider,
          [providerId]: reasoning,
        },
      }));
      toast.success(native ? "Effort saved" : "Thinking setting saved");
    } catch (error) {
      toast.error(
        getErrorMessage(error, native ? "Failed to save effort" : "Failed to save thinking setting"),
      );
    }
  };

  const handleToggleFastMode = async (providerId: string, enabled: boolean) => {
    const native = isNativeProvider(providerId);
    try {
      await invoke(native ? "update_native_ai_fast_mode" : "update_agent_cli_fast_mode", {
        provider: providerId,
        enabled,
      });
      setAISettings((prev) => ({
        ...prev,
        fastModeByProvider: {
          ...prev.fastModeByProvider,
          [providerId]: enabled,
        },
      }));
      toast.success(`Fast mode ${enabled ? "on" : "off"}`);
    } catch (error) {
      toast.error(getErrorMessage(error, "Failed to save fast mode"));
    }
  };
  return {
    // model discovery
    fetchModels,
    getModels,
    isModelsLoading,
    getError,
    // state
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
    setAiModelNeedsReselection,
    setProviderApiKeys,
    setAISettings,
    // actions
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
  };
}
