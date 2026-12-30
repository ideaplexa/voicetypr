import appIcon from "../../../src-tauri/icons/128x128@2x.png";
import { ArrowRight, Mic } from "lucide-react";
import { PrimaryButton, machine } from "@/components/onboarding/Frame";
import { AppBrandIcon } from "@/components/icons/BrandMarks";
import { EXAMPLE, RawWords, droppedWords } from "@/components/onboarding/Proof";

export function AppMark({ className = "size-14 rounded-[14px]" }: { className?: string }) {
  return <img src={appIcon} alt="" aria-hidden="true" className={className} />;
}

/** Step 1: the promise, shown as words in one app and clean text in another. */
export function PromiseStep({ busy, onBegin }: { busy: boolean; onBegin: () => void }) {
  return (
    <section className="flex w-[760px] flex-col items-center gap-8">
      <AppMark className="size-[72px] rounded-[18px] shadow-[0_12px_28px_rgba(34,94,65,0.18)]" />
      <div className="flex flex-col items-center gap-3.5">
        <h1 tabIndex={-1} data-step-heading className="outline-none text-center text-[52px] leading-[1.04] font-semibold tracking-[-2px] whitespace-pre-line text-foreground">
          {"Say it messy.\nIt lands clean."}
        </h1>
        <p className="text-center text-base text-muted-foreground">
          Press a key, talk, and the words appear in whatever app you are using.
        </p>
      </div>
      <div className="flex items-center gap-[18px] self-stretch">
        <div className="flex min-w-0 flex-1 flex-col gap-3 rounded-[14px] bg-secondary px-5 py-4">
          <span className="flex items-center gap-2 text-[13px] font-semibold text-muted-foreground">
            <Mic aria-hidden="true" className="size-3.5" />
            You say
          </span>
          <RawWords raw={EXAMPLE.raw} dropped={droppedWords(EXAMPLE.raw, EXAMPLE.clean)} size={15} />
        </div>
        <span className="flex size-9 shrink-0 items-center justify-center rounded-full bg-sage-bg text-sage">
          <ArrowRight aria-hidden="true" className="size-4" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col gap-3 rounded-[14px] border border-border bg-card px-5 py-4 shadow-[0_8px_24px_rgba(24,24,26,0.06)]">
          <span className="flex items-center gap-2 text-[13px] font-semibold text-muted-foreground">
            <AppBrandIcon appName="Slack" size={7} />
            It lands in Slack
          </span>
          <p className="text-base leading-[1.4] font-medium text-foreground">{EXAMPLE.clean}</p>
        </div>
      </div>
      <div className="flex flex-col items-center gap-3.5">
        <PrimaryButton disabled={busy} onClick={onBegin}>
          Get started
          <ArrowRight aria-hidden="true" className="size-[15px]" />
        </PrimaryButton>
        <div className="flex flex-col items-center gap-1.5 text-center text-sm text-muted-foreground">
          <p>Free for 7 days, no card. We ask for your name and email at the end.</p>
          <p className="text-balance">
            Takes about three minutes, plus the download if you transcribe on this {machine} (500 MB to 1.6 GB). The cleanup shown is optional.
          </p>
        </div>
      </div>
    </section>
  );
}
