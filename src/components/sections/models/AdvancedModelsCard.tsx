import type { SpeechModelEngine } from "@/types";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { ChevronDown } from "lucide-react";
import { ModelOptions } from "./ModelOptions";
import { WhisperSpeedCard } from "./WhisperSpeedCard";
import { TranscriptionPerformanceCard } from "../recording/TranscriptionPerformanceCard";

export function AdvancedModelsCard({
  engine,
  modelName,
  activeLanguage,
  isEnglishOnlyModel,
  local,
}: {
  engine: SpeechModelEngine;
  modelName: string;
  activeLanguage: string;
  isEnglishOnlyModel: boolean;
  local: boolean;
}) {
  return (
    <Collapsible className="overflow-hidden rounded-[14px] border border-border bg-card">
      <CollapsibleTrigger className="group flex w-full items-center gap-3 px-4 py-3 text-left outline-none transition-colors hover:bg-muted/40 focus-visible:bg-muted/50">
        <span className="min-w-0 flex-1">
          <span className="block text-[13.5px] font-medium text-foreground">Advanced</span>
          <span className="mt-0.5 block text-xs text-muted-foreground">
            Paragraphs, cleanup and performance for the model in use.
          </span>
        </span>
        <ChevronDown className="size-4 shrink-0 text-muted-foreground transition-transform group-data-[panel-open]:rotate-180" aria-hidden />
      </CollapsibleTrigger>
      <CollapsibleContent className="border-t border-border/70 px-4 pb-4">
        <ModelOptions
          engine={engine}
          modelName={modelName}
          activeLanguage={activeLanguage}
          isEnglishOnlyModel={isEnglishOnlyModel}
        />
        <div className="mt-3 flex flex-col gap-3">
          {engine === "whisper" && local ? <WhisperSpeedCard /> : null}
          {local ? <TranscriptionPerformanceCard /> : null}
        </div>
      </CollapsibleContent>
    </Collapsible>
  );
}
