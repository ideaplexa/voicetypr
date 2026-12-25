import { Button } from "@/components/settings/SettingsButton";
import { Spinner } from "@/components/ui/spinner";
import { useEffect, useState, type ReactNode } from "react";

export function OnboardingPanel({
  title,
  description,
  children,
  footer,
}: {
  title: string;
  description: string;
  children: ReactNode;
  footer: ReactNode;
}) {
  return (
    <section className="flex w-full flex-col gap-[22px]">
      <div className="mx-auto flex max-w-3xl flex-col items-center gap-2.5 text-center">
        <h2 className="text-[26px] font-semibold tracking-[-0.5px] text-balance">{title}</h2>
        <p className="max-w-2xl text-sm leading-6 text-muted-foreground">{description}</p>
      </div>
      <div>{children}</div>
      {footer}
    </section>
  );
}

export function StepFooter({
  onBack,
  onNext,
  nextDisabled,
  nextLabel,
  onSkip,
  skipLabel,
}: {
  onBack: () => void;
  onNext: () => void | Promise<void>;
  nextDisabled?: boolean;
  nextLabel: string;
  onSkip?: () => void;
  skipLabel?: string;
}) {
  return (
    <div className="flex items-center justify-center gap-[10px]">
      <Button
        variant="outline"
        className="text-[13px] text-muted-foreground hover:text-muted-foreground"
        onClick={onBack}
      >
        Back
      </Button>
      <div className="flex items-center gap-2">
        {onSkip ? (
          <Button variant="ghost" onClick={onSkip}>
            {skipLabel ?? "Skip"}
          </Button>
        ) : null}
        <Button
          variant="outline"
          className="text-[13px] text-muted-foreground hover:text-muted-foreground"
          onClick={() => void onNext()}
          disabled={nextDisabled}
        >
          {nextLabel}
        </Button>
      </div>
    </div>
  );
}

export function LoadingState({ label, onOpenAnyway }: { label: string; onOpenAnyway: () => void }) {
  const [stalled, setStalled] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setStalled(true), 5000);
    return () => window.clearTimeout(timer);
  }, []);
  return (
    <div className="flex items-center justify-center gap-2 py-10 text-sm text-muted-foreground">
      <Spinner />
      {label}
      {stalled ? <Button variant="outline" onClick={onOpenAnyway}>Open Voicetypr anyway</Button> : null}
    </div>
  );
}
