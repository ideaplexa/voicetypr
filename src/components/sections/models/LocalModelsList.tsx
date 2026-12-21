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
import type { ReactNode } from "react";
import type { ModelInfo } from "@/types";
import type { LocalModelActions, ModelEntry } from "./types";

interface LocalModelsListProps extends LocalModelActions {
  models: ModelEntry[];
  /** The model being loaded; its row says so instead of "In use". */
  loadingModel?: string | null;
  /** The model whose last load failed. */
  failedModel?: string | null;
  /** Rendered under the selected model row. */
  selectedOptions?: ReactNode;
  dictationLanguage?: string;
}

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

export function LocalModelsList({
  models,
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
  selectedOptions,
  dictationLanguage,
}: LocalModelsListProps) {
  const active = models.find(([name]) => name === currentModel)?.[1];
  return (
    <div className="divide-y divide-border">
      {models.map(([name, model]) => {
        const displayName = getModelDisplayName(name, { [name]: model });
        const progress = downloadProgress[name];
        // An update keeps the installed model in use until the new files are in place.
        const updating = model.downloaded && Boolean(model.update_size) && progress !== undefined;
        const usable =
          model.downloaded && !model.requires_setup && (progress === undefined || updating);
        const selected = usable && !activeRemoteServer && currentModel === name;
        const decimal = model.engine === "parakeet" && model.runtime === "onnx";
        const size = localModelSize(model);
        const busy = progress !== undefined || verifyingModels.has(name);
        const update =
          usable && !busy && model.update_size ? sizeLabel(model.update_size, decimal) : null;
        const error = downloadErrors[name];
        const phase = downloadPhases[name];
        const preparing = progress !== undefined && (phase === "preparing" || /^compiling(?: |$)/.test(phase ?? ""));
        const supported = model.supported_languages ?? (model.engine === "whisper" && name.endsWith(".en") ? ["en"] : null);
        const incompatible = !selected && dictationLanguage && supported?.length && !supported.includes(dictationLanguage);
        const languageDetail = model.engine === "parakeet"
          ? model.runtime === "onnx" && supported && supported.length > 1 ? `${supported.length} languages`
            : supported?.length === 1 ? languageName(supported[0]) : "Multilingual"
          : "Local transcription";
        const detail = preparing && active && !activeRemoteServer && !selected
          ? `Getting ready for this ${machineName()}, once, under a minute. Keep using ${active.display_name}.`
          : incompatible ? `Can't transcribe ${languageName(dictationLanguage)}` : `${languageDetail} · ${size}`;
        return (
          <div key={name} className={cn(selected && "bg-sage-bg")}>
          <div className="flex min-h-[60px] items-center gap-3 px-4 py-3">
            <Radio.Root
              value={name}
              aria-label={`Use ${displayName}`}
              disabled={!usable}
              className={cn(
                "size-4 shrink-0 rounded-full border border-border",
                selected && "border-[5px] border-sage",
                usable && "cursor-pointer",
              )}
            />
            <div className="min-w-0 flex-1">
              <p className="truncate text-[13.5px] leading-[normal] font-medium text-foreground">{displayName}</p>
              <p className="mt-0.5 truncate text-xs leading-[normal] text-muted-foreground">{detail}</p>
              {update ? (
                <p className="mt-0.5 text-xs text-muted-foreground">Update available: more accurate, {update}</p>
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
                {!preparing && <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Cancel ${displayName} download`}
                  onClick={() => onCancelDownload(name)}
                >
                  <X className="size-3" />
                </Button>}
              </span>
            ) : selected && loadingModel === name ? (
              <span className="flex items-center gap-1 text-xs text-sage">
                <Spinner className="size-3" />
                Loading…
              </span>
            ) : selected && failedModel === name ? (
              <span className="text-xs text-muted-foreground">Not loaded</span>
            ) : selected ? (
              <span className="text-xs font-medium text-sage">In use</span>
            ) : usable ? (
              <span className="text-xs text-muted-foreground">Downloaded</span>
            ) : (
              <Button size="sm" variant="ghost" onClick={() => onDownload(name)}>
                <Download className="size-3.5" />
                Download
              </Button>
            )}
            {model.downloaded && (onRepair || onDelete) ? (
              <DropdownMenu>
                <DropdownMenuTrigger
                  render={
                    <Button variant="ghost" size="icon-sm" aria-label={`${displayName} options`} />
                  }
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
          {selected && selectedOptions ? <div className="px-4 pb-2">{selectedOptions}</div> : null}
          </div>
        );
      })}
    </div>
  );
}
