import { FrameHeading, PrimaryButton, QuietButton } from "@/components/onboarding/Frame";
import type { PolishReadiness } from "@/lib/polish-ready";
import { Settings2, Sparkles } from "lucide-react";

export function PolishStep({ readiness, busy, onOpenPolish, onNext }: {
  readiness: PolishReadiness | null;
  busy: boolean;
  onOpenPolish: () => void;
  onNext: () => void;
}) {
  return (
    <section className="flex w-[540px] flex-col items-center gap-[30px]">
      <FrameHeading
        title="Let AI tidy your words"
        line="Polish is optional AI cleanup. It uses an AI provider you connect."
      />
      <div className="flex items-start gap-3.5 self-stretch rounded-2xl border border-border bg-card px-[22px] py-5">
        <span className="flex size-[38px] shrink-0 items-center justify-center rounded-[9px] bg-sage-bg text-sage">
          <Sparkles aria-hidden="true" className="size-[19px]" />
        </span>
        <div className="space-y-2 text-[15px] leading-[1.4] text-muted-foreground">
          <p>Use an API key from OpenAI, Anthropic, Groq or OpenRouter, or a CLI agent you already use, such as Claude Code or Codex.</p>
          <p>Local dictation, Dictionary and spoken punctuation work offline with Polish off.</p>
          <p role="status">{readiness === "works"
            ? "Polish is on with your AI provider."
            : readiness === "turn_on"
              ? "Your AI provider is connected. You can turn on Polish in Settings → Polish."
              : "Continue to try dictation. You can set up your AI provider anytime in Settings → Polish."}</p>
        </div>
      </div>
      <PrimaryButton disabled={busy} onClick={onNext}>Continue</PrimaryButton>
      <QuietButton disabled={busy} onClick={onOpenPolish}>
        <Settings2 aria-hidden="true" className="size-[15px]" />
        Open Settings → Polish
      </QuietButton>
    </section>
  );
}
