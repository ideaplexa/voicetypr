import { humanizeModelId } from "@/lib/model-display";
import type { AiPolishModelStats } from "@/types";
import type { AISettings } from "@/types/ai";
import type { AIProviderConfig, AIProviderModel, AgentCliProbe } from "@/types/providers";
import {
  AGENT_CLI_DEFAULT_LABEL,
  CLI_DEFAULT_MODEL_VALUE,
  cliDefaultUnavailable,
  currentModelFor,
  fallbackAgentCliDefault,
  defaultAgentCliReasoning,
  getAgentCliProbeState,
  shortModelName,
  isAgentCliProvider,
  isDefaultAgentCliModel,
  modelMatchesQuery,
  toModelSelectValue,
  qualifyModelId,
  type ModelPickerGroup,
  type ModelPickerItem,
} from "./agentCli";
import {
  DEFAULT_NATIVE_EFFORT,
  isNativeProvider,
  nativeEffortLevels,
  resolveNativeEffort,
} from "./nativeProvider";

export const EMPTY_RECOMMENDED_ITEMS: ModelPickerItem[] = [];
export const EMPTY_OTHER_ITEMS: ModelPickerItem[] = [];

const RECOMMENDED_GROUP_LABEL = "Recommended";
const ALL_MODELS_GROUP_LABEL = "All models";

export const SMALL_FAST_DICTATION_HINT = "Small & fast — recommended for dictation";
export const AGENT_CLI_TYPICAL_LATENCY = "~5s typical";

export function polishStatsKey(provider: string, model: string): string {
  return `${provider}\0${model}`;
}

export function formatPolishLatencyChip(stats?: AiPolishModelStats): string {
  if (!stats || stats.runs <= 0) {
    return "not used yet";
  }
  const seconds = (stats.avg_ms / 1000).toFixed(1);
  const unit = stats.runs === 1 ? "run" : "runs";
  return `≈${seconds}s · your last ${stats.runs} ${unit}`;
}

export interface ProviderRowProps {
  provider: AIProviderConfig;
  aiSettings: AISettings;
  providerApiKeys: Record<string, boolean>;
  agentCliStatus: Record<string, AgentCliProbe>;
  agentCliProbing: Record<string, boolean>;
  customModelName: string;
  guidedSetupProvider: string | null;
  setGuidedSetupProvider: (provider: string | null) => void;
  isModelsLoading: (providerId: string) => boolean;
  getModels: (providerId: string) => AIProviderModel[];
  fetchModels: (providerId: string) => void;
  getError: (providerId: string) => string | null;
  getDisplayModels: (providerId: string) => AIProviderModel[];
  providerQuery: string;
  showGuidedSetup: boolean;
  /** Why text can't leave this computer for this provider, when it can't. */
  blocked?: string;
  polishStatsMap?: ReadonlyMap<string, AiPolishModelStats>;
  onSelectModel: (
    providerId: string,
    modelId: string,
    options?: { autoDefault?: boolean },
  ) => Promise<void>;
  /** Saves the model for a provider that is not active, without activating it. */
  onRememberModel: (providerId: string, modelId: string) => Promise<void>;
  onSelectReasoning: (providerId: string, reasoning: string) => Promise<void>;
  onToggleFastMode: (providerId: string, enabled: boolean) => Promise<void>;
  onRefreshAgentCli: (provider: AIProviderConfig) => Promise<void>;
  onSetupApiKey: (providerId: string) => Promise<void>;
  onRemoveApiKey: (providerId: string) => Promise<void>;
}

export interface ProviderRowViewModel {
  agentCli: boolean;
  agentProbe: AgentCliProbe | undefined;
  agentCliReady: boolean;
  agentCliChecking: boolean;
  agentCliRefreshing: boolean;
  hasKey: boolean;
  isSelected: boolean;
  /** True once this provider has an explicit selection, including the blank CLI default. */
  hasSelectedProviderModel: boolean;
  selectedModel: string;
  /** pi/omp have no model Polish can run, so the user chooses one of the latest. */
  needsLatestModel: boolean;
  modelSelectValue: string | undefined;
  modelPickerGroups: ModelPickerGroup[];
  selectedModelItem: ModelPickerItem | null;
  statusCopy: string | null;
  reasoning: string;
  reasoningLevels: string[];
  fastModeEnabled: boolean;
  /** Cloud rows: whether the selected model accepts a fast service tier. */
  supportsFastMode: boolean;
  polishStats: AiPolishModelStats | undefined;
  latencyChipCopy: string;
}

export function toPickerItem(providerId: string, model: AIProviderModel): ModelPickerItem {
  return {
    value: toModelSelectValue(model.id),
    label: isDefaultAgentCliModel(model)
      ? AGENT_CLI_DEFAULT_LABEL
      : shortModelName(model.id, model.name),
    qualifiedId: qualifyModelId(providerId, model.id),
    model,
  };
}

export function buildModelPickerGroups(
  displayModels: AIProviderModel[],
  providerId: string,
): ModelPickerGroup[] {
  const recommendedItems = EMPTY_RECOMMENDED_ITEMS.slice();
  const otherItems = EMPTY_OTHER_ITEMS.slice();
  for (const model of displayModels) {
    (model.recommended ? recommendedItems : otherItems).push(toPickerItem(providerId, model));
  }
  return [
    { value: RECOMMENDED_GROUP_LABEL, items: recommendedItems },
    { value: ALL_MODELS_GROUP_LABEL, items: otherItems },
  ].filter((group) => group.items.length > 0);
}

export function buildProviderRowViewModel(props: ProviderRowProps): ProviderRowViewModel {
  const {
    provider,
    aiSettings,
    providerApiKeys,
    agentCliStatus,
    agentCliProbing,
    customModelName,
    getDisplayModels,
    providerQuery,
  } = props;

  const agentCli = isAgentCliProvider(provider.id);
  const agentProbe = agentCli ? agentCliStatus[provider.id] : undefined;
  const agentCliState = agentProbe ? getAgentCliProbeState(agentProbe) : null;
  const agentCliChecking = agentCli && !agentProbe && agentCliProbing[provider.id];
  const agentCliRefreshing = agentCli && Boolean(agentProbe) && agentCliProbing[provider.id];
  const agentCliReady = agentCliState === "ready";
  const hasKey = agentCli ? agentCliReady : Boolean(providerApiKeys[provider.id]);
  const isSelected = aiSettings.provider === provider.id;
  const hasSelectedProviderModel =
    Object.prototype.hasOwnProperty.call(aiSettings.modelsByProvider, provider.id) || isSelected;
  const discoveredModels = getDisplayModels(provider.id);
  const currentModel = provider.isCustom
    ? aiSettings.modelsByProvider.custom || customModelName
    : currentModelFor(
        provider.id,
        Object.prototype.hasOwnProperty.call(aiSettings.modelsByProvider, provider.id)
          ? aiSettings.modelsByProvider[provider.id]
          : aiSettings.provider === provider.id
            ? aiSettings.model
            : "",
        discoveredModels,
      );
  const needsLatestModel = currentModel === null;
  const selectedModel = currentModel ?? "";
  const defaultAgentCliModel = agentCli && !cliDefaultUnavailable(provider.id, discoveredModels)
    ? (discoveredModels.find(isDefaultAgentCliModel) ?? fallbackAgentCliDefault(provider.id))
    : undefined;
  const models =
    defaultAgentCliModel && !discoveredModels.some(isDefaultAgentCliModel)
      ? [defaultAgentCliModel, ...discoveredModels]
      : discoveredModels;
  const modelSelectValue = needsLatestModel
    ? undefined
    : hasSelectedProviderModel
    ? toModelSelectValue(selectedModel)
    : defaultAgentCliModel
      ? CLI_DEFAULT_MODEL_VALUE
      : undefined;
  const providerMatches = provider.name.toLowerCase().includes(providerQuery);
  const displayModels =
    providerQuery && !providerMatches
      ? models.filter((model) => modelMatchesQuery(model, providerQuery))
      : models;
  const modelPickerGroups = buildModelPickerGroups(displayModels, provider.id);
  const modelPickerItems = modelPickerGroups.flatMap((group) => group.items);
  const selectedModelItem =
    modelPickerItems.find((item) => item.value === modelSelectValue) ??
    (selectedModel && !needsLatestModel
      ? toPickerItem(provider.id, {
          id: selectedModel,
          name: humanizeModelId(selectedModel),
          recommended: false,
        })
      : null);
  const selectedModelCapabilities = models.find((model) => model.id === selectedModel);
  // Cloud (native API key) rows resolve effort from the selected model's
  // advertised levels; agent-CLI rows use the probed static levels instead.
  const cloudReasoningLevels = agentCli
    ? []
    : nativeEffortLevels(selectedModelCapabilities?.reasoningLevels);
  const cloudReasoning = isNativeProvider(provider.id)
    ? (resolveNativeEffort(aiSettings.reasoningByProvider[provider.id], cloudReasoningLevels) ??
      DEFAULT_NATIVE_EFFORT)
    : (aiSettings.reasoningByProvider[provider.id] ?? DEFAULT_NATIVE_EFFORT);
  const versionedCopy = (copy: string) =>
    agentProbe?.version ? `${copy} · v${agentProbe.version}` : copy;
  const installedCopy = versionedCopy("Installed");
  const updateRequiredCopy = versionedCopy("Update required");
  const statusCopy = agentCli
    ? agentCliChecking
      ? "Checking installation…"
      : agentCliRefreshing
        ? agentCliReady
          ? `${installedCopy} · Refreshing…`
          : agentCliState === "outdated"
            ? `${updateRequiredCopy} · Refreshing…`
            : "Refreshing installation…"
        : agentCliReady
          ? installedCopy
          : agentCliState === "outdated"
            ? updateRequiredCopy
            : agentCliState === "missing"
              ? "Not found on this computer"
              : "Installation status unavailable"
    : hasKey
      ? isSelected
        ? null
        : "Ready"
      : provider.isCustom
        ? "Server address needed"
        : "API key required";

  const polishStats =
    needsLatestModel || (!agentCli && !selectedModel)
      ? undefined
      : props.polishStatsMap?.get(polishStatsKey(provider.id, selectedModel));

  return {
    agentCli,
    agentProbe,
    agentCliReady,
    agentCliChecking,
    agentCliRefreshing,
    hasKey,
    isSelected,
    hasSelectedProviderModel,
    selectedModel,
    needsLatestModel,
    modelSelectValue,
    modelPickerGroups,
    selectedModelItem,
    statusCopy,
    reasoning: agentCli
      ? (aiSettings.reasoningByProvider[provider.id] ?? defaultAgentCliReasoning(provider.id))
      : cloudReasoning,
    reasoningLevels: agentCli ? (agentProbe?.reasoningLevels ?? []) : cloudReasoningLevels,
    fastModeEnabled: aiSettings.fastModeByProvider[provider.id] ?? (provider.id === "codex"),
    supportsFastMode: agentCli
      ? Boolean(agentProbe?.supportsFastMode)
      : Boolean(selectedModelCapabilities?.supportsFastMode),
    polishStats,
    latencyChipCopy: formatPolishLatencyChip(polishStats),
  };
}

export function providerRowShellClass(isSelected: boolean, clickable: boolean) {
  return `rounded-lg border p-3 transition-colors select-none ${
    clickable
      ? "cursor-pointer hover:border-sage/40 hover:bg-muted/30 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      : ""
  } ${isSelected ? "border-sage/50 bg-sage-bg/40" : "border-border/60 bg-background"}`;
}
