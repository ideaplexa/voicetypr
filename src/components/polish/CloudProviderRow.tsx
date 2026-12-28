import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/settings/SettingsButton";
import {
  Combobox,
  ComboboxCollection,
  ComboboxContent,
  ComboboxEmpty,
  ComboboxGroup,
  ComboboxInput,
  ComboboxItem,
  ComboboxLabel,
  ComboboxList,
} from "@/components/ui/combobox";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/settings/SettingsSwitch";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { ExternalLink, Key, RefreshCw, Settings2, Trash2, Zap } from "lucide-react";
import { toast } from "sonner";
import {
  formatModelCost,
  fromModelSelectValue,
  providerSupportsReasoning,
  type ModelPickerGroup,
  type ModelPickerItem,
} from "./agentCli";
import { formatNativeEffort, isNativeProvider } from "./nativeProvider";
import {
  SMALL_FAST_DICTATION_HINT,
  formatPolishLatencyChip,
  polishStatsKey,
  providerRowShellClass,
  type ProviderRowProps,
  type ProviderRowViewModel,
} from "./providerRowShared";

async function openApiKeyPage(url: string) {
  try {
    await invoke("plugin:opener|open_url", { url, with: null });
  } catch {
    toast.error("Couldn't open the provider page. Please try again.");
  }
}

export function CloudProviderRow({
  props,
  model,
}: {
  props: ProviderRowProps;
  model: ProviderRowViewModel;
}) {
  const {
    provider,
    isModelsLoading,
    fetchModels,
    getError,
    showGuidedSetup,
    setGuidedSetupProvider,
    onSelectModel,
    onRememberModel,
    onSelectReasoning,
    onToggleFastMode,
    onSetupApiKey,
    onRemoveApiKey,
  } = props;
  const {
    hasKey,
    isSelected,
    selectedModel,
    modelPickerGroups,
    selectedModelItem,
    statusCopy,
    reasoning,
    reasoningLevels,
    fastModeEnabled,
    supportsFastMode,
    latencyChipCopy,
  } = model;
  // The backend says which endpoints are on this computer. A custom server
  // stays configurable so a remote address can be moved there.
  const onDevice = props.aiSettings.onDeviceProviders;
  const refused = onDevice?.includes(provider.id) ? undefined : props.blocked;
  const blocked = provider.isCustom ? undefined : refused;
  const notice = provider.isCustom ? (hasKey && onDevice ? refused : undefined) : refused;

  return (
    <div className={providerRowShellClass(isSelected, false)}>
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <div className="flex min-w-0 flex-1 items-start gap-3">
          <ProviderBrandIcon providerId={provider.id} size={8} />
          <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="pointer-events-none text-sm font-semibold text-foreground">
              {provider.name}
            </h3>
            {isSelected && !notice && (
              <Badge variant="secondary" className="text-sage">
                Active
              </Badge>
            )}
            {(notice ?? statusCopy) && (
              <span className="text-xs text-muted-foreground">{notice ?? statusCopy}</span>
            )}
          </div>
          {!provider.isCustom && hasKey && (
            <p className="mt-1 text-xs text-muted-foreground">{latencyChipCopy}</p>
          )}
          </div>
        </div>

        <div className="flex min-w-0 flex-col gap-2 sm:flex-row sm:flex-nowrap sm:items-center sm:justify-end">
          {!provider.isCustom && hasKey && (
            <Combobox<ModelPickerItem>
              items={modelPickerGroups}
              value={selectedModelItem}
              onValueChange={(item) => {
                if (!item) return;
                const modelId = fromModelSelectValue(item.value);
                void (isSelected ? onSelectModel : onRememberModel)(provider.id, modelId);
              }}
              itemToStringLabel={(item) => item.label}
              itemToStringValue={(item) => item.value}
              isItemEqualToValue={(item, value) => item.value === value.value}
              filter={(item, query) => {
                const searchable = [item.label, item.qualifiedId, item.model.sourceProvider ?? ""]
                  .join(" ")
                  .toLowerCase();
                return searchable.includes(query.trim().toLowerCase());
              }}
              autoHighlight
              disabled={Boolean(blocked)}
            >
              <ComboboxInput
                className="w-full sm:w-64"
                placeholder="Search models"
                aria-label={`Model for ${provider.name}`}
                disabled={Boolean(blocked)}
              />
              <ComboboxContent className="min-w-80">
                <ComboboxEmpty>No models found.</ComboboxEmpty>
                <ComboboxList>
                  {(group: ModelPickerGroup) => (
                    <ComboboxGroup key={`${provider.id}-${group.value}`} items={group.items}>
                      <ComboboxLabel>{group.value}</ComboboxLabel>
                      <ComboboxCollection>
                        {(item: ModelPickerItem) => {
                          const cost = formatModelCost(item.model);
                          const detail = [
                            item.model.reasoning || providerSupportsReasoning(provider)
                              ? "reasoning"
                              : "",
                            cost,
                          ]
                            .filter(Boolean)
                            .join(" · ");
                          const itemStats = props.polishStatsMap?.get(
                            polishStatsKey(provider.id, item.model.id),
                          );
                          return (
                            <ComboboxItem key={item.value} value={item}>
                              <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                                <span className="flex min-w-0 items-center justify-between gap-3">
                                  <span className="min-w-0 truncate">
                                    {item.label}
                                    {detail ? ` · ${detail}` : ""}
                                  </span>
                                  <span className="max-w-40 shrink-0 truncate font-mono text-[11px] text-muted-foreground">
                                    {item.qualifiedId}
                                  </span>
                                </span>
                                {(item.model.smallFast || itemStats) && (
                                  <span className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
                                    {item.model.smallFast && (
                                      <span className="inline-flex items-center gap-1 text-sage">
                                        <Zap className="h-3 w-3 shrink-0" aria-hidden="true" />
                                        {SMALL_FAST_DICTATION_HINT}
                                      </span>
                                    )}
                                    {itemStats && (
                                      <span>{formatPolishLatencyChip(itemStats)}</span>
                                    )}
                                  </span>
                                )}
                              </span>
                            </ComboboxItem>
                          );
                        }}
                      </ComboboxCollection>
                    </ComboboxGroup>
                  )}
                </ComboboxList>
              </ComboboxContent>
            </Combobox>
          )}
          {!provider.isCustom && hasKey && isNativeProvider(provider.id) && (
            <>
              {reasoningLevels.length > 0 && (
                <Select
                  value={reasoning}
                  disabled={Boolean(blocked)}
                  onValueChange={(value) =>
                    value != null && void onSelectReasoning(provider.id, value)
                  }
                >
                  <SelectTrigger
                    className="h-9 w-full justify-between gap-2 px-2.5 sm:w-24"
                    aria-label={`Effort for ${provider.name}`}
                  >
                    <SelectValue>
                      <span>{formatNativeEffort(reasoning)}</span>
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {reasoningLevels.map((level) => (
                      <SelectItem key={level} value={level}>
                        <span>{formatNativeEffort(level)}</span>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
              {supportsFastMode && (
                <label
                  className="flex h-9 items-center gap-2 px-1 text-xs font-medium text-muted-foreground"
                  title="Use the provider's faster service tier. Provider pricing may be higher."
                >
                  <span className="flex flex-col leading-tight">
                    <span>Fast</span>
                    <span className="text-[10px] font-normal text-muted-foreground">
                      costs more
                    </span>
                  </span>
                  <Switch
                    aria-label={`Fast mode for ${provider.name}`}
                    checked={fastModeEnabled}
                    disabled={Boolean(blocked)}
                    onCheckedChange={(enabled) => void onToggleFastMode(provider.id, enabled)}
                  />
                </label>
              )}
            </>
          )}
          {!provider.isCustom && hasKey && !isSelected && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              aria-label={`Use ${provider.name}`}
              onClick={() =>
                void onSelectModel(provider.id, selectedModel, { autoDefault: !selectedModel })
              }
            >
              Use
            </Button>
          )}
          {hasKey ? (
            <>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() =>
                  provider.isCustom
                    ? void onSetupApiKey(provider.id)
                    : void fetchModels(provider.id)
                }
                disabled={Boolean(blocked) || (!provider.isCustom && isModelsLoading(provider.id))}
              >
                {provider.isCustom ? (
                  <Settings2 className="h-3.5 w-3.5" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
                {provider.isCustom ? "Configure" : "Refresh"}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="text-muted-foreground hover:text-destructive"
                aria-label={`Remove ${provider.name} configuration`}
                onClick={async () => {
                  const confirmed = await ask(
                    provider.isCustom
                      ? `Remove configuration for ${provider.name}?`
                      : `Remove API key for ${provider.name}?`,
                    {
                      title: provider.isCustom ? "Remove Configuration" : "Remove API Key",
                      kind: "warning",
                    },
                  );
                  if (confirmed) void onRemoveApiKey(provider.id);
                }}
              >
                <Trash2 className="h-3.5 w-3.5" />
              </Button>
            </>
          ) : (
            <>
              {!provider.isCustom && provider.apiKeyUrl && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => void openApiKeyPage(provider.apiKeyUrl)}
                >
                  <ExternalLink className="h-3.5 w-3.5" />
                  Get key
                </Button>
              )}
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={Boolean(blocked)}
                aria-label={
                  provider.isCustom ? `Configure ${provider.name}` : `Add ${provider.name} API key`
                }
                onClick={() => {
                  if (showGuidedSetup) setGuidedSetupProvider(provider.id);
                  void onSetupApiKey(provider.id);
                }}
              >
                {provider.isCustom ? (
                  <Settings2 className="h-3.5 w-3.5" />
                ) : (
                  <Key className="h-3.5 w-3.5" />
                )}
                {provider.isCustom ? "Configure" : "Add key"}
              </Button>
            </>
          )}
        </div>
      </div>

      {getError(provider.id) && (
        <p className="mt-2 text-xs text-destructive">{getError(provider.id)}</p>
      )}
    </div>
  );
}
