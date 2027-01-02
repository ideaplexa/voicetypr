import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Button } from "@/components/settings/SettingsButton";
import { Spinner } from "@/components/ui/spinner";
import { useModelDownloadProgress } from "@/contexts/ModelManagementContext";
import { languageName, machineName } from "@/lib/engine-switch";
import { formatModelSize } from "@/lib/formatModelSize";
import { friendlyModelError } from "@/lib/friendlyErrors";
import { localModelMaker } from "@/lib/localModelMaker";
import { getModelDisplayName } from "@/lib/model-display";
import type { ModelInfo } from "@/types";
import { Download, Ellipsis } from "lucide-react";
import { localDeliveryLabel } from "./localCapabilities";
import {
  CancelDownloadButton,
  DeliveryFact,
  DownloadProgress,
  SourceFacts,
  SourceRadio,
  SourceRow,
  SourceRowButton,
  type SourceRadioState,
} from "./SourceRow";
import type { LocalModelActions, ModelEntry } from "./types";

export function localModelSize(model: ModelInfo) {
  return formatModelSize(model.size ?? 0);
}

/** "279 of 665 MB": the unit is said once when both sides share it. */
function downloadedOfTotal(percent: number, total: number) {
  const done = formatModelSize((total * percent) / 100);
  const all = formatModelSize(total);
  const unit = all.slice(all.indexOf(" "));
  return `${done.endsWith(unit) ? done.slice(0, -unit.length) : done} of ${all}`;
}

/** Language coverage in the user's words: "25 languages", "English", or Whisper's full set. */
export function localLanguageCoverage(name: string, model: ModelInfo): string {
  const supported =
    model.supported_languages ??
    (model.engine === "whisper" && name.endsWith(".en") ? ["en"] : null);
  if (supported) {
    if (supported.length === 1) return languageName(supported[0]);
    return `${supported.length} languages`;
  }
  if (model.engine === "whisper") return "99 languages";
  return "Multilingual";
}

interface LocalModelRowProps extends LocalModelActions {
  name: string;
  model: ModelInfo;
  /** The model being loaded; its row says so instead of "In use". */
  loadingModel?: string | null;
  /** The model whose last load failed. */
  failedModel?: string | null;
  dictationLanguage?: string;
  /** Why to pick it, e.g. the upgrade benefit. */
  why?: string;
  /** The recommended row: its action is the page's one solid button. */
  primary?: boolean;
}

/** One local model row: name, plain-English facts, and its one next action. */
export function LocalModelRow({
  name,
  model,
  downloadProgress,
  downloadPhases,
  verifyingModels,
  downloadErrors,
  onDownload,
  onDelete,
  onCancelDownload,
  onRepair,
  onSwitchSuccessor,
  currentModel,
  loadingModel,
  failedModel,
  activeRemoteServer,
  dictationLanguage,
  why,
  primary,
  nanoMetalPilot,
}: LocalModelRowProps) {
  const displayName = getModelDisplayName(name, { [name]: model });
  const progress = useModelDownloadProgress(name, downloadProgress);
  // An update keeps the installed model in use until the new files are in place.
  const updating = model.downloaded && Boolean(model.update_size) && progress !== undefined;
  const usable = model.downloaded && !model.requires_setup && (progress === undefined || updating);
  const selected = usable && !activeRemoteServer && currentModel === name;
  const size = localModelSize(model);
  const busy = progress !== undefined || verifyingModels.has(name);
  // A retired model keeps working offline with no repair or re-download offer.
  const updateBytes =
    usable && !busy && model.lifecycle !== "retired" && model.update_size ? model.update_size : null;
  const update = updateBytes !== null ? formatModelSize(updateBytes) : null;
  // A smaller Whisper replacement (e.g. the 8-bit Turbo over a 1.6 GB f16
  // file) is a size swap, not an accuracy upgrade. Cohere/Parakeet generations
  // can also be smaller while being more accurate, so keep their update copy.
  const freed =
    model.engine === "whisper" && updateBytes !== null && updateBytes < (model.size ?? 0)
      ? formatModelSize((model.size ?? 0) - updateBytes)
      : null;
  const error = downloadErrors[name];
  const phase = downloadPhases[name];
  const preparing =
    progress !== undefined && (phase === "preparing" || /^compiling(?: |$)/.test(phase ?? ""));
  const supported =
    model.supported_languages ??
    (model.engine === "whisper" && name.endsWith(".en") ? ["en"] : null);
  const incompatible =
    !selected && dictationLanguage && supported?.length && !supported.includes(dictationLanguage);
  const radioState: SourceRadioState = !selected
    ? "use"
    : loadingModel === name
      ? "loading"
      : failedModel === name
        ? "failed"
        : "in-use";
  // Only a real transfer has a percentage; checking and preparing do not.
  const downloading = progress !== undefined && !preparing && !verifyingModels.has(name);
  const cancelLabel = `Cancel ${displayName} download`;
  // A leaving-soon model keeps working while installed and only offers the
  // successor; nothing is deleted or downloaded until the user clicks.
  const successor =
    model.lifecycle === "leaving_soon" && model.downloaded ? (model.successor ?? null) : null;
  const successorBusy = successor
    ? downloadProgress?.[successor.model] !== undefined || verifyingModels.has(successor.model)
    : false;
  const canRepair = Boolean(onRepair) && model.lifecycle !== "retired";
  const menu =
    model.downloaded && (canRepair || onDelete) ? (
      <DropdownMenu>
        <DropdownMenuTrigger
          render={<Button variant="ghost" size="icon-sm" className="size-7" aria-label={`${displayName} options`} />}
        >
          <Ellipsis className="size-4" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {canRepair ? (
            <DropdownMenuItem onClick={() => onRepair?.(name)}>Repair</DropdownMenuItem>
          ) : null}
          {onDelete ? (
            <DropdownMenuItem onClick={() => onDelete(name)}>Remove</DropdownMenuItem>
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>
    ) : null;
  const cancel = downloading ? (
    <CancelDownloadButton label={cancelLabel} onClick={() => onCancelDownload(name)} />
  ) : null;

  return (
    <SourceRow
      tile={<ProviderBrandIcon providerId={localModelMaker(name, model.engine)} />}
      name={displayName}
      why={why}
      selected={selected}
      facts={
        downloading ? (
          <SourceFacts>
            <span className="tabular-nums">
              {`${phase === "cancelling" ? "Cancelling" : "Downloading"} · ${downloadedOfTotal(progress, model.update_size || model.size || 0)}`}
            </span>
          </SourceFacts>
        ) : incompatible ? (
          <SourceFacts>
            <span>Can't transcribe {languageName(dictationLanguage)}</span>
          </SourceFacts>
        ) : (
          <SourceFacts>
            <DeliveryFact delivery={localDeliveryLabel(name, model, { nanoMetalPilot })} />
            <span>{localLanguageCoverage(name, model)}</span>
            <span>{size}</span>
          </SourceFacts>
        )
      }
      notes={
        <>
          {update ? (
            <p className="mt-0.5 text-xs text-muted-foreground">
              {freed
                ? `Smaller version available (${update}, frees ~${freed})`
                : `Update available: more accurate, ${update}`}
            </p>
          ) : null}
          {preparing ? (
            <p className="mt-0.5 text-xs text-muted-foreground">
              Getting ready for this {machineName()}, once, under a minute.
            </p>
          ) : null}
          {successor ? (
            <p className="mt-0.5 text-xs text-muted-foreground">
              {successor.reason ? `Leaving soon. ${successor.reason}` : "Leaving soon."}
            </p>
          ) : null}
          {error && !busy && (!usable || update) ? (
            <p className="text-xs text-destructive">{friendlyModelError(error)}</p>
          ) : null}
        </>
      }
      action={
        <>
          {update ? (
            <SourceRowButton onClick={() => onDownload(name)}>
              <Download className="size-3.5" />
              {freed ? `Switch to ${update}` : "Update"}
            </SourceRowButton>
          ) : null}
          {successor && onSwitchSuccessor ? (
            <SourceRowButton
              disabled={successorBusy}
              onClick={() => void onSwitchSuccessor(name, successor)}
            >
              {`Switch to ${successor.name}`}
            </SourceRowButton>
          ) : null}
          {verifyingModels.has(name) || preparing ? (
            <span className="flex items-center gap-1 text-xs text-muted-foreground">
              <Spinner className="size-3" />
              {preparing ? "Preparing…" : "Verifying"}
            </span>
          ) : downloading ? (
            <DownloadProgress label={`Downloading ${displayName}`} percent={progress} />
          ) : null}
          {/* An update keeps the model usable, so its menu keeps the last slot. */}
          {menu ? cancel : null}
          {usable ? (
            <SourceRadio value={name} label={`Use ${displayName}`} state={radioState} primary={primary} />
          ) : !busy ? (
            <SourceRowButton primary={primary} onClick={() => onDownload(name)}>
              <Download className="size-3.5" />
              Download
            </SourceRowButton>
          ) : null}
        </>
      }
      menu={menu ?? cancel}
    />
  );
}

interface LocalModelsListProps extends LocalModelActions {
  models: ModelEntry[];
  loadingModel?: string | null;
  failedModel?: string | null;
  dictationLanguage?: string;
}

/** A flat list of local model rows, inside the RadioGroup the caller provides. */
export function LocalModelsList({ models, ...actions }: LocalModelsListProps) {
  return (
    <div className="divide-y divide-border">
      {models.map(([name, model]) => (
        <LocalModelRow key={name} name={name} model={model} {...actions} />
      ))}
    </div>
  );
}
