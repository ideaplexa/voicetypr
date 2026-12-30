import { FrameHeading, PrimaryButton, Radio, Tag, machine } from "@/components/onboarding/Frame";
import { moveWithArrows } from "@/components/onboarding/arrowKeys";
import type { SourceType } from "@/components/onboarding/onboardingTypes";
import { ProviderBrandIcon } from "@/components/icons/BrandMarks";
import { cn } from "@/lib/utils";
import { ArrowRight, Cloud, Globe, KeyRound, Laptop, Lock, Monitor, Network, Power, WifiOff, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

const cloudIds = ["soniox", "deepgram", "muse", "assemblyai", "openai", "groq", "cohere", "gemini"];

function Bullet({ icon: Icon, children }: { icon: LucideIcon; children: ReactNode }) {
  return (
    <li className="flex items-center gap-2.5 text-[13.5px] leading-[1.3] text-muted-foreground">
      <Icon aria-hidden="true" className="size-4 shrink-0 text-sage" />
      {children}
    </li>
  );
}

function Choice({
  on,
  busy,
  title,
  recommended,
  children,
  onClick,
}: {
  on: boolean;
  busy: boolean;
  title: string;
  recommended?: boolean;
  children: ReactNode;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={on}
      tabIndex={on ? 0 : -1}
      disabled={busy}
      onClick={onClick}
      className={cn(
        "flex min-h-[262px] w-[292px] flex-col items-stretch gap-4 rounded-[16px] p-[18px] text-left transition-colors motion-reduce:transition-none",
        on ? "border-[1.5px] border-sage bg-sage-bg" : "border border-border bg-card hover:bg-accent/60",
      )}
    >
      <span className="flex items-center gap-2.5">
        <span className="min-w-0 flex-1 truncate text-[17px] font-semibold text-foreground">{title}</span>
        {recommended ? <Tag>Recommended</Tag> : null}
        <Radio on={on} />
      </span>
      {children}
    </button>
  );
}

/** Step 3: where transcription runs. */
export function VoiceSourceStep({
  sourceType,
  busy,
  onConfirmSource,
  onNext,
}: {
  sourceType: SourceType;
  busy: boolean;
  onConfirmSource: (source: SourceType) => void;
  onNext: () => void;
}) {
  return (
    <section className="flex w-[920px] flex-col items-center gap-[30px]">
      <FrameHeading
        title="Choose your voice engine"
        line={`Most people start on this ${machine}. You can change this any time.`}
      />
      <div role="radiogroup" aria-label="Voice engine" onKeyDown={moveWithArrows} className="flex items-start justify-center gap-4 self-stretch">
        <Choice on={sourceType === "local"} busy={busy} title={`On this ${machine}`} recommended onClick={() => onConfirmSource("local")}>
          <span className="flex items-center gap-4 rounded-[12px] border border-border bg-card px-4 py-4">
            <span className="flex size-10 items-center justify-center rounded-[10px] bg-sage-bg text-sage">
              <Laptop aria-hidden="true" className="size-5" />
            </span>
            <span className="flex flex-col gap-1">
              <span className="text-[15.5px] font-semibold text-foreground">Private, on-device engine</span>
              <span className="text-sm text-muted-foreground">Fits your language</span>
            </span>
          </span>
          <ul className="flex flex-col gap-2.5 px-1">
            <Bullet icon={Lock}>Your audio never leaves this {machine}</Bullet>
            <Bullet icon={WifiOff}>Works offline after one download</Bullet>
            <Bullet icon={KeyRound}>No AI account or API key needed</Bullet>
          </ul>
        </Choice>
        <Choice on={sourceType === "cloud"} busy={busy} title="Cloud" onClick={() => onConfirmSource("cloud")}>
          <span className="grid grid-cols-4 gap-2 rounded-[12px] bg-secondary p-3">
            {cloudIds.map((id) => <ProviderBrandIcon key={id} providerId={id} size={8} />)}
          </span>
          <ul className="flex flex-col gap-2.5 px-1">
            <Bullet icon={KeyRound}>Uses your own account and key</Bullet>
            <Bullet icon={Globe}>More languages with some providers</Bullet>
            <Bullet icon={Cloud}>Audio goes to the one you pick</Bullet>
          </ul>
        </Choice>
        <Choice on={sourceType === "remote"} busy={busy} title="Another computer" onClick={() => onConfirmSource("remote")}>
          <span className="flex items-center gap-4 rounded-[12px] border border-border bg-card px-4 py-4">
            <span className="flex size-10 items-center justify-center rounded-[10px] bg-secondary text-foreground">
              <Network aria-hidden="true" className="size-5" />
            </span>
            <span className="flex flex-col gap-1">
              <span className="text-[15.5px] font-semibold text-foreground">Your other Mac or PC</span>
              <span className="text-sm text-muted-foreground">On your network</span>
            </span>
          </span>
          <ul className="flex flex-col gap-2.5 px-1">
            <Bullet icon={Monitor}>Uses a stronger computer</Bullet>
            <Bullet icon={Lock}>Audio stays on your network</Bullet>
            <Bullet icon={Power}>Keep Voicetypr open on it</Bullet>
          </ul>
        </Choice>
      </div>
      <PrimaryButton disabled={busy} onClick={onNext}>
        Continue
        <ArrowRight aria-hidden="true" className="size-[15px]" />
      </PrimaryButton>
    </section>
  );
}
