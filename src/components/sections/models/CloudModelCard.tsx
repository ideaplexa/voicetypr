import { Button } from "@/components/settings/SettingsButton";
import { Badge } from "@/components/ui/badge";
import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { Radio } from "@base-ui/react/radio";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { getCloudProviderByModel, resolveCloudModelLabel } from "@/lib/cloudProviders";
import { getModelDisplayName } from "@/lib/model-display";
import { cn } from "@/lib/utils";
import { type ModelInfo, isCloudModel } from "@/types";
import type { ReactNode } from "react";
import { cloudCapabilityLabel } from "./cloudCapabilities";

export interface CloudModelCardProps {
  name: string;
  model: ModelInfo;
  currentModel?: string;
  activeRemoteServer: string | null;
  onSelect: (modelName: string) => Promise<void> | void;
  clearActiveRemote: () => Promise<void>;
  openCloudModal: (providerId: string, mode: "connect" | "update") => void;
  onDisconnect: (modelName: string) => void;
  onModelChange: (providerId: string, modelId: string) => void;
  footer?: ReactNode;
  /** Cloud transcription is off: only removing a key stays available. */
  blocked?: boolean;
}

/** One cloud provider row: brand, real model, honest live/file delivery, and its key controls. */
export function CloudModelCard({
  name,
  model,
  currentModel,
  activeRemoteServer,
  openCloudModal,
  onDisconnect,
  onModelChange,
  footer,
  blocked = false,
}: CloudModelCardProps) {
  if (!isCloudModel(model)) return null;
  const provider = getCloudProviderByModel(name) ?? getCloudProviderByModel(model.engine);
  const ready = !!model.downloaded && !model.requires_setup;
  const selected = ready && currentModel === name && !activeRemoteServer;
  const availableModels = model.available_models ?? [];
  const selectedModelId =
    (model.underlying_model &&
      availableModels.some((option) => option.id === model.underlying_model) &&
      model.underlying_model) ||
    availableModels[0]?.id;
  const modelDisplayName =
    resolveCloudModelLabel(model) ||
    getModelDisplayName(name, { [name]: model }) ||
    provider?.displayName ||
    name;
  const providerName = provider?.displayName || provider?.providerName || name;
  const hasChoices = availableModels.length > 1;

  return (
    <div data-provider={name} className={cn(selected && "bg-sage-bg")}>
      <div className="flex flex-wrap items-center gap-3 px-4 py-3">
        <ProviderBrandIcon providerId={name} size={7} className="shrink-0" />
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <p className="truncate text-[13.5px] font-medium leading-[normal] text-foreground">
              {providerName}
            </p>
            {model.recommended ? (
              <Badge variant="secondary" className="bg-sage-bg text-sage">
                Recommended
              </Badge>
            ) : null}
          </div>
          <p className="mt-0.5 text-xs leading-[normal] text-muted-foreground">
            {hasChoices ? cloudCapabilityLabel(model.engine) : `${modelDisplayName} · ${cloudCapabilityLabel(model.engine)}`}
            {ready ? "" : " · Needs a key"}
          </p>
        </div>
        {hasChoices ? (
          <Select
            items={availableModels.map((option) => ({
              value: option.id,
              label: option.display_name,
            }))}
            value={selectedModelId}
            disabled={blocked}
            onValueChange={(modelId) => {
              if (modelId != null) void onModelChange(name, modelId);
            }}
          >
            <SelectTrigger
              size="sm"
              className="w-[216px]"
              aria-label={`${providerName} transcription model`}
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {availableModels.map((option) => (
                <SelectItem key={option.id} value={option.id}>
                  {option.display_name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
        {ready ? (
          <Radio.Root
            value={name}
            disabled={blocked}
            aria-label={`Use ${providerName}`}
            className={cn(
              "flex h-7 shrink-0 cursor-pointer data-disabled:cursor-default data-disabled:opacity-50 items-center gap-1.5 rounded-full border px-2.5 text-xs font-medium transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
              selected
                ? "border-sage bg-sage-bg text-sage"
                : "border-border text-muted-foreground hover:border-foreground/30 hover:text-foreground",
            )}
          >
            {selected ? (
              <>
                <span className="size-1.5 rounded-full bg-sage" aria-hidden />
                In use
              </>
            ) : (
              "Use"
            )}
          </Radio.Root>
        ) : null}
        <Button
          size="sm"
          variant="ghost"
          disabled={blocked}
          onClick={() => openCloudModal(name, ready ? "update" : "connect")}
        >
          {ready ? "Replace key" : "Add key"}
        </Button>
        {ready ? (
          <Button
            size="sm"
            variant="ghost"
            className="text-muted-foreground"
            onClick={() => onDisconnect(name)}
          >
            Remove key
          </Button>
        ) : null}
      </div>
      {footer}
    </div>
  );
}
