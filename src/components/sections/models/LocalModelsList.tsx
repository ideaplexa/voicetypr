import { Button } from "@/components/settings/SettingsButton";
import { Radio } from "@base-ui/react/radio";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Spinner } from "@/components/ui/spinner";
import { friendlyModelError } from "@/lib/friendlyErrors";
import { getModelDisplayName } from "@/lib/model-display";
import { languageName, machineName } from "@/lib/engine-switch";
import { cn } from "@/lib/utils";
import { Download, Ellipsis, X } from "lucide-react";
import { useModelDownloadProgress } from "@/contexts/ModelManagementContext";
import type { ModelInfo } from "@/types";
import { localDeliveryLabel } from "./localCapabilities";
import type { LocalModelActions, ModelEntry } from "./types";

/** ONNX sizes are decimal, as in the app's free-space message. */
function sizeLabel(bytes: number, decimal: boolean): string {
  if (decimal) return `${Math.round(bytes / 1_000_000)} MB`;
  return bytes >= 1024 ** 3
    ? `${(bytes / 1024 ** 3).toFixed(1)} GB`
    : `${Math.round(bytes / 1024 ** 2)} MB`;
}

export function localModelSize(model: ModelInfo) {
  return sizeLabel(model.size ?? 0, model.engine === "parakeet" && model.runtime === "onnx");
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
  /** Plain-English lead-in for the facts line, e.g. the upgrade benefit. */
  detailPrefix?: string;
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
  currentModel,
  loadingModel,
  failedModel,
  activeRemoteServer,
  dictationLanguage,
  detailPrefix,
  nanoMetalPilot,
}: LocalModelRowProps) {
  const displayName = getModelDisplayName(name, { [name]: model });
  const progress = useModelDownloadProgress(name, downloadProgress);
  // An update keeps the installed model in use until the new files are in place.
  const updating = model.downloaded && Boolean(model.update_size) && progress !== undefined;
  const usable = model.downloaded && !model.requires_setup && (progress === undefined || updating);
  const selected = usable && !activeRemoteServer && currentModel === name;
  const decimal = model.engine === "parakeet" && model.runtime === "onnx";
  const size = localModelSize(model);
  const busy = progress !== undefined || verifyingModels.has(name);
  const update = usable && !busy && model.update_size ? sizeLabel(model.update_size, decimal) : null;
  const error = downloadErrors[name];
  const phase = downloadPhases[name];
  const preparing =
    progress !== undefined && (phase === "preparing" || /^compiling(?: |$)/.test(phase ?? ""));
  const supported =
    model.supported_languages ??
    (model.engine === "whisper" && name.endsWith(".en") ? ["en"] : null);
  const incompatible =
    !selected && dictationLanguage && supported?.length && !supported.includes(dictationLanguage);
  const facts = incompatible
    ? `Can't transcribe ${languageName(dictationLanguage)}`
    : `${localLanguageCoverage(name, model)} · ${size} · ${localDeliveryLabel(name, model, { nanoMetalPilot })}`;
  const detail = detailPrefix ? `${detailPrefix} ${facts}` : facts;

  const radioText = selected
    ? loadingModel === name
      ? "loading"
      : failedModel === name
        ? "failed"
        : "in-use"
    : "use";

  return (
    <div className={cn(selected && "bg-sage-bg")}>
      <div className="flex min-h-[60px] items-center gap-3 px-4 py-3">
        <div className="min-w-0 flex-1">
          <p className="truncate text-[13.5px] font-medium leading-[normal] text-foreground">
            {displayName}
          </p>
          <p className="mt-0.5 truncate text-xs leading-[normal] text-muted-foreground">
            {detail}
          </p>
          {update ? (
            <p className="mt-0.5 text-xs text-muted-foreground">
              Update available: more accurate, {update}
            </p>
          ) : null}
          {preparing ? (
            <p className="mt-0.5 text-xs text-muted-foreground">
              Getting ready for this {machineName()}, once, under a minute.
            </p>
          ) : null}
          {error && !busy && (!usable || update) ? (
            <p className="text-xs text-destructive">{friendlyModelError(error)}</p>
          ) : null}
        </div>
        {update ? (
          <Button size="sm" variant="ghost" onClick={() => onDownload(name)}>
            <Download className="size-3.5" />
            Update
          </Button>
        ) : null}
        {verifyingModels.has(name) ? (
          <span className="flex items-center gap-1 text-xs text-muted-foreground">
            <Spinner className="size-3" />
            Verifying
          </span>
        ) : progress !== undefined ? (
          <span className="flex items-center gap-1 text-xs text-sage">
            <Spinner className="size-3" />
            {preparing
              ? "Preparing…"
              : `${phase === "cancelling" ? "Cancelling" : "Downloading"} ${Math.round(progress)}%`}
            {!preparing && (
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={`Cancel ${displayName} download`}
                onClick={() => onCancelDownload(name)}
              >
                <X className="size-3" />
              </Button>
            )}
          </span>
        ) : null}
        {usable ? (
          <Radio.Root
            value={name}
            aria-label={`Use ${displayName}`}
            className={cn(
              "flex h-7 shrink-0 cursor-pointer items-center gap-1.5 rounded-full border px-2.5 text-xs font-medium transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
              selected
                ? "border-sage bg-sage-bg text-sage"
                : "border-border text-muted-foreground hover:border-foreground/30 hover:text-foreground",
            )}
          >
            {radioText === "loading" ? (
              <>
                <Spinner className="size-3" aria-hidden />
                Loading…
              </>
            ) : radioText === "failed" ? (
              "Not loaded"
            ) : radioText === "in-use" ? (
              <>
                <span className="size-1.5 rounded-full bg-sage" aria-hidden />
                In use
              </>
            ) : (
              "Use"
            )}
          </Radio.Root>
        ) : !busy ? (
          <Button size="sm" variant="ghost" onClick={() => onDownload(name)}>
            <Download className="size-3.5" />
            Download
          </Button>
        ) : null}
        {model.downloaded && (onRepair || onDelete) ? (
          <DropdownMenu>
            <DropdownMenuTrigger
              render={<Button variant="ghost" size="icon-sm" aria-label={`${displayName} options`} />}
            >
              <Ellipsis className="size-4" />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {onRepair ? (
                <DropdownMenuItem onClick={() => onRepair(name)}>Repair</DropdownMenuItem>
              ) : null}
              {onDelete ? (
                <DropdownMenuItem onClick={() => onDelete(name)}>Remove</DropdownMenuItem>
              ) : null}
            </DropdownMenuContent>
          </DropdownMenu>
        ) : null}
      </div>
    </div>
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
