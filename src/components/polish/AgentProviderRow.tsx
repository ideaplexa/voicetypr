import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/settings/SettingsButton";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/settings/SettingsSwitch";
import { Check, Copy, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import { formatReasoningLevel } from "./agentCli";
import { AgentModelPickerDialog } from "./AgentModelPickerDialog";
import {
  AGENT_CLI_TYPICAL_LATENCY,
  providerRowShellClass,
  type ProviderRowProps,
  type ProviderRowViewModel,
} from "./providerRowShared";

function AgentCliUpdateCommand({
  command,
  providerName,
}: {
  command: string;
  providerName: string;
}) {
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timeout = window.setTimeout(() => setCopied(false), 1_500);
    return () => window.clearTimeout(timeout);
  }, [copied]);

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  };

  return (
    <div className="mt-2 flex flex-wrap items-center gap-2 rounded-md border border-warn/25 bg-warn-bg px-2.5 py-2 text-xs">
      <span className="font-medium text-warn">Update required. Run:</span>
      <code className="rounded bg-background/80 px-1.5 py-0.5 font-mono text-[11px] text-foreground">
        {command}
      </code>
      <Button
        type="button"
        variant="outline"
        size="xs"
        aria-label={`Copy ${providerName} update command`}
        onClick={() => void copy()}
      >
        {copied ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
        {copied ? "Copied" : "Copy"}
      </Button>
    </div>
  );
}

export function AgentProviderRow({
  props,
  model,
}: {
  props: ProviderRowProps;
  model: ProviderRowViewModel;
}) {
  const {
    provider,
    agentCliProbing,
    isModelsLoading,
    getModels,
    fetchModels,
    getError,
    onSelectModel,
    onSelectReasoning,
    onToggleFastMode,
    onRefreshAgentCli,
  } = props;
  const {
    hasKey,
    isSelected,
    hasSelectedProviderModel,
    selectedModel,
    needsLatestModel,
    modelPickerGroups,
    selectedModelItem,
    statusCopy,
    reasoning,
    reasoningLevels,
    fastModeEnabled,
    agentCliReady: cliReady,
    agentProbe,
    polishStats,
    latencyChipCopy,
  } = model;
  const { blocked } = props;
  // Coding CLIs send text off this computer.
  const agentCliReady = cliReady && !blocked;
  const selectable = hasKey && !blocked;
  const autoDefaultOnSelect = !isSelected && !hasSelectedProviderModel;

  return (
    <div
      role={selectable ? "button" : undefined}
      tabIndex={selectable ? 0 : undefined}
      aria-pressed={selectable ? isSelected : undefined}
      aria-label={selectable ? `Select ${provider.name}` : undefined}
      className={providerRowShellClass(isSelected, selectable)}
      onClick={(event) => {
        if (!selectable || needsLatestModel) return;
        const interactive =
          event.target instanceof Element
            ? event.target.closest(
                "button, input, label, [role='combobox'], [role='listbox'], [role='option'], [role='switch'], [role='dialog']",
              )
            : null;
        if (
          (interactive &&
            interactive !== event.currentTarget &&
            event.currentTarget.contains(interactive)) ||
          (event.target instanceof Element && !event.currentTarget.contains(event.target))
        ) {
          return;
        }
        void onSelectModel(provider.id, selectedModel, { autoDefault: autoDefaultOnSelect });
      }}
      onKeyDown={(event) => {
        if (!selectable || needsLatestModel) return;
        if (event.key !== "Enter" && event.key !== " ") return;
        if (event.target instanceof Element && event.target !== event.currentTarget) {
          return;
        }
        event.preventDefault();
        void onSelectModel(provider.id, selectedModel, { autoDefault: autoDefaultOnSelect });
      }}
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <div className="flex min-w-0 flex-1 items-start gap-3">
          <ProviderBrandIcon providerId={provider.id} size={8} />
          <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="pointer-events-none text-sm font-semibold text-foreground">
              {provider.name}
            </h3>
            {isSelected && (
              <Badge variant="secondary" className="text-sage">
                Active
              </Badge>
            )}
            {blocked && <span className="text-xs text-muted-foreground">{blocked}</span>}
            {!blocked && statusCopy &&
              (agentProbe?.state === "outdated" ? (
                <Badge
                  variant="outline"
                  className="border-warn/25 bg-warn-bg text-warn"
                >
                  {statusCopy}
                </Badge>
              ) : (
                <span className="text-xs text-muted-foreground">{statusCopy}</span>
              ))}
          </div>
          <p className="mt-1 flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
            <span>{AGENT_CLI_TYPICAL_LATENCY}</span>
            {(agentCliReady || polishStats) && (
              <>
                <span aria-hidden="true">·</span>
                <span>{latencyChipCopy}</span>
              </>
            )}
          </p>
          </div>
        </div>

        <div className="flex min-w-0 flex-col gap-2 sm:flex-row sm:flex-nowrap sm:items-center sm:justify-end">
          <AgentModelPickerDialog
            provider={provider}
            groups={modelPickerGroups}
            selectedItem={selectedModelItem}
            emptyLabel={needsLatestModel ? "Choose one of the latest models" : undefined}
            disabled={!agentCliReady}
            loading={isModelsLoading(provider.id)}
            onOpen={() => {
              if (getModels(provider.id).length === 0) {
                void fetchModels(provider.id);
              }
            }}
            onSelect={(modelId) => void onSelectModel(provider.id, modelId)}
          />
          {reasoningLevels.length > 0 && (
            <Select
              value={reasoning}
              disabled={!agentCliReady}
              onValueChange={(value) => value != null && void onSelectReasoning(provider.id, value)}
            >
              <SelectTrigger
                className="h-9 w-full justify-between gap-2 px-2.5 sm:w-24"
                aria-label={`${provider.id === "claude-code" ? "Effort" : "Thinking"} for ${provider.name}`}
              >
                <SelectValue>
                  <span>{formatReasoningLevel(reasoning)}</span>
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                {reasoningLevels.map((level) => (
                  <SelectItem key={level} value={level}>
                    <span>{formatReasoningLevel(level)}</span>
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}
          {agentProbe?.supportsFastMode && (
            <label
              className="flex h-9 items-center gap-2 px-1 text-xs font-medium text-muted-foreground"
              title="Use this app's faster service mode. Provider pricing may be higher."
            >
              Fast
              <Switch
                aria-label={`Fast mode for ${provider.name}`}
                checked={fastModeEnabled}
                disabled={!agentCliReady}
                onCheckedChange={(enabled) => void onToggleFastMode(provider.id, enabled)}
              />
            </label>
          )}
          <Button
            type="button"
            variant="outline"
            size="icon-sm"
            aria-label={`Refresh ${provider.name} status`}
            title={`Refresh ${provider.name} status`}
            onClick={() => void onRefreshAgentCli(provider)}
            disabled={Boolean(blocked) || agentCliProbing[provider.id]}
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${agentCliProbing[provider.id] ? "animate-spin" : ""}`}
            />
          </Button>
        </div>
      </div>

      {agentProbe?.state === "outdated" && agentProbe.updateCommand && (
        <AgentCliUpdateCommand command={agentProbe.updateCommand} providerName={provider.name} />
      )}

      {getError(provider.id) && (
        <p className="mt-2 text-xs text-destructive">{getError(provider.id)}</p>
      )}
    </div>
  );
}
