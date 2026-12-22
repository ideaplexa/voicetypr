import { ArrowRight } from "lucide-react";
import { Button } from "@/components/ui/button";

function PolishMotif() {
  return (
    <svg viewBox="0 0 148 42" className="h-10 w-full text-muted-foreground" fill="none" aria-hidden="true">
      <path d="M4 25c8-13 14 9 22-4s14 9 22-4 14 9 22-4" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" opacity=".48" />
      <path d="M72 21h32" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" opacity=".35" />
      <path d="m101 17 5 4-5 4" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" opacity=".35" />
      <path d="M116 12v18" stroke="var(--sage)" strokeWidth="2" strokeLinecap="round" />
      <path d="M124 16h18M124 22h14M124 28h18" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" opacity=".55" />
    </svg>
  );
}

/** Calm first-run state: explain the outcome, then offer exactly one next step. */
export function PolishEmptyState({ onConnectAI }: { onConnectAI: () => void }) {
  return (
    <section className="rounded-[18px] border border-border bg-card px-6 py-8 text-center shadow-2xs">
      <div className="mx-auto max-w-[390px]">
        <PolishMotif />
        <h2 className="mt-5 text-[17px] font-semibold tracking-[-0.2px] text-foreground">
          Polish turns rough dictation into clean text.
        </h2>
        <div className="mt-4 grid gap-2 rounded-[14px] bg-muted/60 p-3 text-left text-[13px] leading-5">
          <p className="text-muted-foreground">“um so let's ship it tomorrow”</p>
          <div className="flex items-center gap-2 text-foreground">
            <ArrowRight className="size-3.5 shrink-0 text-sage" aria-hidden />
            <p>“Let's ship it tomorrow.”</p>
          </div>
        </div>
        <p className="mt-4 text-[13px] leading-5 text-muted-foreground">
          Connect an AI account or use an app already on this computer. Polish only runs after you turn it on.
        </p>
        <Button className="mt-5" onClick={onConnectAI}>Connect AI</Button>
      </div>
    </section>
  );
}
