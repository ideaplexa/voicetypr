import { ChevronRight } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { IndustryPacks } from "@/components/settings/IndustryPacks";
import type { WritingSettings } from "@/types/writing";

export function WordPackDisclosure({
  settings,
  loaded,
  update,
}: {
  settings: WritingSettings;
  loaded: boolean;
  update: (patch: Partial<WritingSettings>) => void;
}) {
  return (
    <Collapsible className="mt-4 overflow-hidden rounded-[14px] border border-border bg-card shadow-2xs">
      <CollapsibleTrigger className="group flex w-full items-center gap-3 px-5 py-[15px] text-left transition-colors hover:bg-muted/45 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
        <span className="text-[13.5px] font-medium leading-[normal] text-foreground">Add a word pack</span>
        <span className="min-w-0 flex-1 truncate text-[12.5px] leading-[normal] text-muted-foreground">
          Ready-made words for your field
        </span>
        <ChevronRight aria-hidden className="size-4 shrink-0 text-muted-foreground transition-transform group-data-[panel-open]:rotate-90" />
      </CollapsibleTrigger>
      <CollapsibleContent className="border-t border-border">
        <IndustryPacks embedded settings={settings} loaded={loaded} update={update} />
      </CollapsibleContent>
    </Collapsible>
  );
}
