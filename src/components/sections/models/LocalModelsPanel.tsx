import { Input } from "@/components/ui/input";
import { Collapsible, CollapsibleContent } from "@/components/ui/collapsible";
import { RadioGroup } from "@base-ui/react/radio-group";
import type { SwitchSource } from "@/lib/engine-switch";
import { cn } from "@/lib/utils";
import { ChevronDown, Search } from "lucide-react";
import { useMemo, useState } from "react";
import { getModelDisplayName } from "@/lib/model-display";
import { LocalModelRow } from "./LocalModelsList";
import { TinyAsrRow } from "./TinyAsrRow";
import type { TinyAsrPacksState } from "./useTinyAsrPacks";
import type { LocalModelActions, ModelEntry } from "./types";

interface LocalModelsPanelProps extends LocalModelActions {
  models: ModelEntry[];
  /** The router's pick for the user's languages, when there is one. */
  recommendation: SwitchSource | null;
  /** e.g. "Recommended for English" or "Recommended for your languages". */
  recommendationHeading: string | null;
  value: string;
  onValueChange: (model: string) => void;
  loadingModel?: string | null;
  failedModel?: string | null;
  dictationLanguage?: string;
  isLoading?: boolean;
  tinyasr: TinyAsrPacksState;
}

function ModelSection({
  label,
  children,
}: {
  label: string;
  children: React.ReactNode;
}) {
  return (
    <section>
      <h3 className="pb-1.5 text-[10.5px] font-semibold uppercase leading-[13px] tracking-[0.6px] text-muted-foreground">
        {label}
      </h3>
      <div className="overflow-hidden rounded-[14px] border border-border bg-card">{children}</div>
    </section>
  );
}

/** Plain-English upgrade pitch comparing the pick with the model in use, if any. */
function upgradeBenefit(
  recommended: ModelEntry,
  current: ModelEntry | undefined,
  models: ModelEntry[],
): string | null {
  if (!current || current[0] === recommended[0]) return null;
  const [, rec] = recommended;
  const [, cur] = current;
  const accuracy = (rec.accuracy_score ?? 0) - (cur.accuracy_score ?? 0);
  const speed = (rec.speed_score ?? 0) - (cur.speed_score ?? 0);
  const currentName = getModelDisplayName(current[0], Object.fromEntries(models)) ?? current[0];
  if (accuracy >= 1) {
    return speed >= 0
      ? `Fewer mistakes than ${currentName}, just as fast.`
      : `Fewer mistakes than ${currentName}.`;
  }
  if (speed >= 1 && accuracy >= 0) return `Faster than ${currentName}.`;
  return null;
}

/** The This Mac/PC tab: the router's pick, what's already here, and the rest behind a disclosure. */
export function LocalModelsPanel({
  models,
  recommendation,
  recommendationHeading,
  value,
  onValueChange,
  isLoading,
  tinyasr,
  ...rowActions
}: LocalModelsPanelProps) {
  const [query, setQuery] = useState("");
  const nothingDownloaded = !models.some(([, model]) => model.downloaded && !model.requires_setup);
  // Collapsed by default once anything is downloaded; the user's choice wins.
  const [toggled, setToggled] = useState<boolean | null>(null);
  // A selected TinyASR with no packs needs its drawer in view.
  const needsPacks = value === "tinyasr" && models.some(([name, model]) => name === value && !model.downloaded);
  const open = toggled ?? (nothingDownloaded || needsPacks);

  const currentEntry = value ? models.find(([name]) => name === value) : undefined;
  // TinyASR's packs share one row: a recommended pack recommends that row.
  const recommendedModel = recommendation?.engine === "tinyasr" ? "tinyasr" : recommendation?.model;
  const recommendedEntry = models.find(([name]) => name === recommendedModel);
  const recommendedName = recommendedEntry?.[0];
  // TinyASR has no scores to compare.
  const benefit = recommendedEntry && recommendedName !== "tinyasr" && currentEntry?.[0] !== "tinyasr"
    ? upgradeBenefit(recommendedEntry, currentEntry, models)
    : null;
  const downloadedEntries = models.filter(
    ([name, model]) => name !== recommendedName && model.downloaded && !model.requires_setup,
  );
  const restEntries = models.filter(
    ([name, model]) =>
      name !== recommendedName && !(model.downloaded && !model.requires_setup),
  );

  const filteredRest = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return restEntries;
    return restEntries.filter(([name, model]) =>
      (getModelDisplayName(name, { [name]: model }) ?? name).toLowerCase().includes(needle),
    );
  }, [query, restEntries]);

  const searching = query.trim().length > 0;
  const panelOpen = open || searching;

  const row = ([name, model]: ModelEntry, recommended?: { why?: string }) =>
    name === "tinyasr" ? (
      <TinyAsrRow
        key={name}
        model={model}
        tinyasr={tinyasr}
        currentModel={rowActions.currentModel}
        activeRemoteServer={rowActions.activeRemoteServer}
        loadingModel={rowActions.loadingModel}
        failedModel={rowActions.failedModel}
        dictationLanguage={rowActions.dictationLanguage}
        recommendedPacks={
          recommended && recommendation?.engine === "tinyasr"
            ? (recommendation.packs?.length ? recommendation.packs : [recommendation.model])
            : undefined
        }
        primary={Boolean(recommended)}
      />
    ) : (
      <LocalModelRow
        key={name}
        name={name}
        model={model}
        why={recommended?.why}
        primary={Boolean(recommended)}
        {...rowActions}
      />
    );

  return (
    <RadioGroup
      aria-label="Local models"
      value={value}
      onValueChange={onValueChange}
      className="flex flex-col gap-4"
    >
      {recommendedEntry ? (
        <ModelSection label={recommendationHeading ?? "Recommended for you"}>
          {row(recommendedEntry, { why: benefit ?? undefined })}
        </ModelSection>
      ) : null}

      {downloadedEntries.length > 0 ? (
        <ModelSection label="Downloaded">
          <div className="divide-y divide-border">
            {downloadedEntries.map((entry) => row(entry))}
          </div>
        </ModelSection>
      ) : null}

      {restEntries.length > 0 ? (
        <Collapsible
          open={panelOpen}
          onOpenChange={(next) => setToggled(next)}
          className="overflow-hidden rounded-[14px] border border-border bg-card"
        >
          <div className="flex items-center gap-2 px-4 py-2.5">
            <button
              type="button"
              onClick={() => {
                if (panelOpen && searching) setQuery("");
                setToggled(!panelOpen);
              }}
              aria-expanded={panelOpen}
              className="flex min-w-0 flex-1 items-center gap-2 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring rounded-md"
            >
              <ChevronDown
                className={cn(
                  "size-4 shrink-0 text-muted-foreground transition-transform",
                  panelOpen && "rotate-180",
                )}
                aria-hidden
              />
              <span className="text-[13px] font-medium text-foreground">
                All models ({restEntries.length})
              </span>
            </button>
            <span className="relative ml-auto flex items-center">
              <Search className="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground" aria-hidden />
              <Input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="Search models"
                aria-label="Search models"
                className="h-7 w-40 rounded-[8px] pl-7 text-xs"
              />
            </span>
          </div>
          <CollapsibleContent keepMounted={false}>
            <div className="divide-y divide-border border-t border-border">
              {filteredRest.map((entry) => row(entry))}
              {searching && filteredRest.length === 0 ? (
                <p className="px-4 py-3 text-sm text-muted-foreground">
                  No models match “{query.trim()}”.
                </p>
              ) : null}
            </div>
          </CollapsibleContent>
        </Collapsible>
      ) : null}

      {models.length === 0 ? (
        <p className="px-1 text-sm text-muted-foreground">
          {isLoading ? "Loading models…" : "No local models available."}
        </p>
      ) : null}
    </RadioGroup>
  );
}
