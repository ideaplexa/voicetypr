import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { Button } from "@/components/settings/SettingsButton";
import { Badge } from "@/components/ui/badge";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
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
import { type CloudModelInfo, type ModelInfo, type SpeechModelEngine, isCloudModel } from "@/types";
import { Ellipsis } from "lucide-react";
import type { ReactNode } from "react";
import cloudDelivery from "./cloudDelivery.json";
import { DeliveryFact, SourceFacts, SourceRadio, SourceRow, SourceRowButton } from "./SourceRow";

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

/** Whether this provider has a saved key. */
export function isConnectedProvider(model: ModelInfo): model is CloudModelInfo {
  return isCloudModel(model) && !!model.downloaded && !model.requires_setup;
}

// A Rust test holds cloudDelivery.json to the resolver in provider_capabilities/resolve.rs.
const deliveryOf = (engine: SpeechModelEngine) =>
  (cloudDelivery as Partial<Record<SpeechModelEngine, string>>)[engine] ?? "after_you_stop";

/** What the delivery alone does not say: AssemblyAI's languages, Muse's whole sentences. */
function deliveryNote(engine: SpeechModelEngine): string | undefined {
  if (engine === "assemblyai") return "In 32 languages";
  if (deliveryOf(engine) === "live_turns") return "A sentence at a time";
  return undefined;
}

/** One cloud provider: brand, delivery, and once it has a key, its model, use, and key menu. */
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
  const connected = isConnectedProvider(model);
  const selected = connected && currentModel === name && !activeRemoteServer;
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
  const note = deliveryNote(model.engine);

  return (
    <div data-provider={name} className={cn(selected && "bg-sage-bg/45")}>
      <SourceRow
        tile={<ProviderBrandIcon providerId={name} className="shrink-0" />}
        name={
          <>
            {providerName}
            {model.recommended ? (
              <Badge variant="secondary" className="ml-2 align-middle text-muted-foreground">
                Recommended
              </Badge>
            ) : null}
          </>
        }
        facts={
          <SourceFacts>
            <DeliveryFact
              delivery={deliveryOf(model.engine) === "after_you_stop" ? "Batch" : "Realtime"}
            />
            {note ? <span>{note}</span> : null}
            {connected && !hasChoices ? <span className="truncate">{modelDisplayName}</span> : null}
          </SourceFacts>
        }
        action={
          connected ? (
            <>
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
                    className="w-[216px] rounded-[8px] text-xs data-[size=sm]:h-7"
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
              <span className={cn("flex", blocked && "opacity-50")}>
                <SourceRadio
                  value={name}
                  label={`Use ${providerName}`}
                  state={selected ? "in-use" : "use"}
                />
              </span>
            </>
          ) : (
            <SourceRowButton disabled={blocked} onClick={() => openCloudModal(name, "connect")}>
              Add key
            </SourceRowButton>
          )
        }
        menu={
          connected ? (
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    className="size-7"
                    aria-label={`${providerName} options`}
                  />
                }
              >
                <Ellipsis className="size-4" />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem disabled={blocked} onClick={() => openCloudModal(name, "update")}>
                  Replace key
                </DropdownMenuItem>
                <DropdownMenuItem onClick={() => onDisconnect(name)}>Remove key</DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          ) : null
        }
      />
      {footer}
    </div>
  );
}
