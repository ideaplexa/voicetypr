import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { localModelMaker } from "@/lib/localModelMaker";
import { GetHelpButton } from "@/components/onboarding/GetHelp";
import { formatModelSize } from "@/lib/formatModelSize";
import { moveWithArrows } from "@/components/onboarding/arrowKeys";
import { failureReason } from "@/components/onboarding/OfflinePreparationStatus";
import { supportsSpokenLanguage } from "@/components/onboarding/useOfflinePreparation";
import { Radio, Tag, machine } from "@/components/onboarding/Frame";
import { Switch } from "@/components/settings/SettingsSwitch";
import { cn } from "@/lib/utils";
import { isMacOS } from "@/lib/platform";
import { isLocalModel, type ModelInfo, type TranscriptionAcceleration } from "@/types";
import { ChevronDown, Download, Zap } from "lucide-react";
import { useEffect, useRef, useState } from "react";

export interface ReadinessLocalPanelProps {
  localModelNames: string[];
  recommendedModel: string | undefined;
  /** The model being prepared for this computer, while it downloads. */
  preparing: string | null | undefined;
  /** The spoken language: models that don't support it say so. */
  language: string;
  models: Record<string, ModelInfo>;
  downloadProgress: Record<string, number>;
  downloadPhases?: Record<string, string>;
  verifyingModels: Set<string>;
  downloadErrors: Record<string, string>;
  currentModel: string | undefined;
  isLoading: boolean;
  hasDownloadedLocalModel: boolean;
  localReady: boolean;
  transcriptionAcceleration: TranscriptionAcceleration | undefined;
  onDownload: (modelName: string) => void;
  /** Picks a model; one that isn't here yet downloads only from Download or Continue. */
  onSelectLocal: (modelName: string) => void;
  onCancelDownload: (modelName: string) => void;
  isModelReady: (name: string) => boolean;
  onGpuToggle: (checked: boolean) => void;
}

/** The frames' words for each shipped model. */
const ABOUT: Record<string, string> = {
  "Parakeet V3": "Fast · 25 languages",
  "Parakeet Ultra": "Fast · higher accuracy · 25 languages",
  "Parakeet Unified (English)": "English · Realtime",
  "Nemotron 3.5": "Many languages · Realtime",
  "Parakeet V2 (English)": "English",
  "Large v3 Turbo": "Many languages",
  "Large v3": "Many languages · largest",
  "Small (English)": "English",
  "Base (English)": "English · smallest",
  TinyASR: "Many languages · about 40 MB per pack",
};

/** The on-device models the panel lists, recommended first. */
export function shownLocalModels(localModelNames: string[], recommendedModel: string | undefined, models: Record<string, ModelInfo>) {
  return [
    ...localModelNames.filter((name) => name === recommendedModel),
    ...localModelNames.filter((name) => name !== recommendedModel),
  ].filter((name) => models[name] && isLocalModel(models[name]) && !(isMacOS && models[name].display_name === "Small (English)"));
}

/** The voice-setup model half: the recommendation first, alternatives behind one control. */
export function ReadinessLocalPanel({
  localModelNames,
  recommendedModel,
  preparing,
  language,
  models,
  downloadProgress,
  downloadPhases,
  verifyingModels,
  downloadErrors,
  currentModel,
  isLoading,
  localReady,
  transcriptionAcceleration,
  onDownload,
  onSelectLocal,
  onCancelDownload,
  isModelReady,
  onGpuToggle,
}: ReadinessLocalPanelProps) {
  const [choosing, setChoosing] = useState(false);
  const names = shownLocalModels(localModelNames, recommendedModel, models);
  const primaryName = preparing ?? recommendedModel ?? names[0];
  const alternatives = names.filter((name) => name !== primaryName);
  // Picking an alternative makes it the first card, so focus follows it there.
  const panel = useRef<HTMLDivElement>(null);
  const picked = useRef<string | null>(null);
  useEffect(() => {
    if (picked.current !== primaryName) return;
    picked.current = null;
    panel.current?.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]')?.focus();
  }, [primaryName]);

  const row = (name: string, featured = false) => {
    const model = models[name];
    if (!model) return null;
    const ready = isModelReady(name);
    const error = ready ? undefined : downloadErrors[name];
    const verifying = !error && verifyingModels.has(name);
    const progress = error ? undefined : downloadProgress[name];
    const on = name === primaryName;
    const inUse = ready && localReady && currentModel === name;
    const about = ABOUT[model.display_name] ??
      ((model.supported_languages?.length ?? 0) > 1 ? "Many languages" : "English");
    const percent = verifying ? 100 : Math.round(progress ?? 0);
    const total = model.size ?? 0;
    const supported = model.engine === "tinyasr" && name === recommendedModel
      ? true
      : supportsSpokenLanguage(model, language);
    const status = ready
      ? currentModel === name ? `Ready on this ${machine}` : "Downloaded"
      : error
        ? `The download stopped. ${failureReason(error)}`
        : progress !== undefined || verifying
          ? `${formatModelSize((total * percent) / 100)} of ${formatModelSize(total)} · ${percent}%`
          : "Not downloaded yet";
    return (
      <div key={name} className={cn("flex flex-col gap-4 rounded-[14px] border p-[18px]", featured ? (on ? "border-sage bg-sage-bg" : "border-border bg-card") : "border-border bg-card")}>
        <div className="flex items-start gap-3.5">
          <button
            type="button"
            role="radio"
            aria-checked={on}
            aria-label={model.display_name}
            tabIndex={on ? 0 : -1}
            onClick={() => {
              if (!on) picked.current = name;
              onSelectLocal(name);
            }}
            className="flex min-w-0 flex-1 items-start gap-3.5 text-left"
          >
            <span className="mt-0.5 flex shrink-0"><Radio on={on} /></span>
            <ProviderBrandIcon providerId={localModelMaker(name, model.engine)} size={8} />
            <span className="flex min-w-0 flex-1 flex-col gap-1">
              <span className="flex min-w-0 flex-wrap items-center gap-2">
                <span className="text-[16px] font-semibold text-foreground">{model.display_name}</span>
                {name === recommendedModel ? <Tag>Recommended</Tag> : null}
              </span>
              <span className="text-sm text-muted-foreground">
                {supported ? about : `${about} · not your language`}
              </span>
            </span>
          </button>
          <span className="flex flex-col items-end gap-1 text-sm text-muted-foreground tabular-nums">
            <span>{formatModelSize(total)}</span>
            {inUse ? <span className="font-medium text-sage">In use</span> : null}
          </span>
        </div>
        {!ready && !error && progress !== undefined ? (
          <div className="flex flex-col gap-2">
            <div
              role="progressbar"
              aria-label={`Downloading ${model.display_name}`}
              aria-valuenow={percent}
              aria-valuemin={0}
              aria-valuemax={100}
              className={cn("relative h-1.5 overflow-hidden rounded-full bg-border", verifying && "animate-pulse motion-reduce:animate-none")}
            >
              <span className="absolute inset-y-0 left-0 rounded-full bg-sage" style={{ width: `${percent}%` }} />
            </div>
            <div className="flex min-h-[30px] items-center justify-between gap-3">
              <p className="text-sm text-muted-foreground tabular-nums">{status}</p>
              {verifying ? null : (
                <button
                  type="button"
                  aria-label={`Cancel downloading ${model.display_name}`}
                  onClick={() => onCancelDownload(name)}
                  className="rounded-lg border border-border px-3 py-1 text-[13.5px] font-medium text-foreground hover:bg-accent"
                >
                  Cancel
                </button>
              )}
            </div>
          </div>
        ) : <p role={error ? "alert" : undefined} className={cn("text-sm", error ? "text-destructive" : "text-muted-foreground")}>{status}</p>}
        {!ready && progress === undefined && !verifying ? (
          <div className="flex items-center gap-3">
            <button
              type="button"
              aria-label={`${error ? "Retry" : "Download"} ${model.display_name}`}
              onClick={() => {
                if (!on) picked.current = name;
                onDownload(name);
              }}
              className="flex w-fit items-center gap-1.5 rounded-lg border border-border px-3 py-1.5 text-[13.5px] font-medium text-foreground hover:bg-accent"
            >
              <Download aria-hidden="true" className="size-3.5" />
              {error ? "Retry" : "Download"}
            </button>
            {error ? <GetHelpButton problem="model-download" /> : null}
          </div>
        ) : null}
      </div>
    );
  };

  return (
    <div ref={panel} role="radiogroup" aria-label="Model" onKeyDown={moveWithArrows} className="flex min-w-0 flex-col gap-4 self-stretch">
      <div className="flex flex-col gap-1.5">
        <h3 className="text-[17px] font-semibold text-foreground">Recommended for this {machine}</h3>
        <p className="text-sm text-muted-foreground">One download, then it works offline.</p>
      </div>
      {primaryName ? row(primaryName, true) : (
        <p className="rounded-[14px] border border-border bg-card px-[18px] py-4 text-sm text-muted-foreground">
          {isLoading ? "Loading local models…" : "No local models available. Go back to choose Cloud or Another computer."}
        </p>
      )}
      {alternatives.length > 0 ? (
        <div className="flex flex-col gap-3">
          <button
            type="button"
            aria-expanded={choosing}
            onClick={() => setChoosing((open) => !open)}
            className="flex items-center justify-center gap-1.5 text-[14.5px] font-medium text-sage"
          >
            Choose another model
            <ChevronDown aria-hidden="true" className={cn("size-4 transition-transform motion-reduce:transition-none", choosing && "rotate-180")} />
          </button>
          {choosing ? <div className="flex flex-col gap-3">{alternatives.map((name) => row(name))}</div> : null}
        </div>
      ) : null}
      {models[currentModel ?? ""]?.gpu_controls_available === true && (
        <label className="flex items-center justify-between gap-3 rounded-[14px] border border-border bg-card px-[18px] py-3">
          <span className="flex items-center gap-2 text-sm font-medium"><Zap aria-hidden="true" className="size-4 text-sage" />Use GPU acceleration</span>
          <Switch
            checked={(transcriptionAcceleration ?? "auto") !== "cpu"}
            onCheckedChange={onGpuToggle}
            aria-label="Use GPU acceleration"
          />
        </label>
      )}
      {downloadPhases?.[primaryName ?? ""] === "preparing" ? <p className="text-sm text-muted-foreground">Preparing…</p> : null}
    </div>
  );
}
