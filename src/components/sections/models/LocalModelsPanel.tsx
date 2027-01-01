import { Input } from "@/components/ui/input";
import { Collapsible, CollapsibleContent } from "@/components/ui/collapsible";
import { RadioGroup } from "@base-ui/react/radio-group";
import type { SwitchSource } from "@/lib/engine-switch";
import { cn } from "@/lib/utils";
import { ChevronDown, Search } from "lucide-react";
import { useMemo, useState } from "react";
import { getModelDisplayName } from "@/lib/model-display";
import { LocalModelRow } from "./LocalModelsList";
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
  ...rowActions
}: LocalModelsPanelProps) {
  const [query, setQuery] = useState("");
  const nothingDownloaded = !models.some(([, model]) => model.downloaded && !model.requires_setup);
  // Collapsed by default once anything is downloaded; the user's choice wins.
  const [toggled, setToggled] = useState<boolean | null>(null);
  const open = toggled ?? nothingDownloaded;

  const currentEntry = value ? models.find(([name]) => name === value) : undefined;
  const recommendedEntry = recommendation
    ? models.find(([name]) => name === recommendation.model)
    : undefined;
  const recommendedName = recommendedEntry?.[0];
  const benefit = recommendedEntry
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

  return (
    <RadioGroup
      aria-label="Local models"
      value={value}
      onValueChange={onValueChange}
      className="flex flex-col gap-4"
    >
      {recommendedEntry ? (
        <ModelSection label={recommendationHeading ?? "Recommended for you"}>
          <LocalModelRow
            name={recommendedEntry[0]}
            model={recommendedEntry[1]}
            why={benefit ?? undefined}
            primary
            {...rowActions}
          />
        </ModelSection>
      ) : null}

      {downloadedEntries.length > 0 ? (
        <ModelSection label="Downloaded">
          <div className="divide-y divide-border">
            {downloadedEntries.map(([name, model]) => (
              <LocalModelRow key={name} name={name} model={model} {...rowActions} />
            ))}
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
              {filteredRest.map(([name, model]) => (
                <LocalModelRow key={name} name={name} model={model} {...rowActions} />
              ))}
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
