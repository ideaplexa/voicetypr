import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import type { SourceFilter } from "./types";

interface SourceTab {
  value: SourceFilter;
  label: string;
  /** The active transcription source lives behind this tab. */
  inUse: boolean;
}

interface SourceTabsProps {
  value: SourceFilter;
  tabs: readonly SourceTab[];
  onValueChange: (value: SourceFilter) => void;
}

/** Browsing tabs only: switching panels never changes the active transcription source. */
export function SourceTabs({ value, tabs, onValueChange }: SourceTabsProps) {
  return (
    <ToggleGroup
      aria-label="Transcription sources"
      value={[value]}
      onValueChange={(values) => {
        const next = values.find((candidate) => candidate !== value);
        if (next) onValueChange(next as SourceFilter);
      }}
      className="self-start rounded-[10px] bg-muted p-[3px]"
      spacing={0.5}
    >
      {tabs.map((tab) => (
        <ToggleGroupItem
          key={tab.value}
          value={tab.value}
          aria-label={tab.label}
          className="flex h-auto items-center gap-1.5 rounded-[7px] border border-transparent bg-transparent px-3 py-1.5 text-[12.5px] font-medium leading-[normal] text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 aria-pressed:bg-card! aria-pressed:font-semibold aria-pressed:text-foreground aria-pressed:shadow-sm dark:aria-pressed:border-foreground/30"
        >
          {tab.inUse ? <span className="size-1.5 rounded-full bg-sage" aria-hidden /> : null}
          {tab.label}
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  );
}
