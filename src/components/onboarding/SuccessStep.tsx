import type { BareModifierSpec } from "@/components/HotkeyInput";
import { StepErrorAlert } from "@/components/onboarding/OnboardingChrome";
import { formatBareModifierLabel } from "@/components/onboarding/onboardingTypes";
import {
  LicenseRequiredNotice,
  type blockedLicenseStatus,
} from "@/components/sections/LicenseRequiredNotice";
import { Button } from "@/components/ui/button";
import { Spinner } from "@/components/ui/spinner";
import { formatHotkey } from "@/lib/hotkey-utils";
import { ShieldCheck } from "lucide-react";

export function SuccessStep({
  capturedBareModifier,
  holdToTalk,
  hotkey,
  telemetryOptIn,
  analyticsOptIn,
  isSavingCompletion,
  onTelemetryChange,
  onAnalyticsChange,
  onComplete,
  finishError,
  onOpenAnyway,
  onReportProblem,
  licenseBlocked,
  onBuy,
  onHaveKey,
}: {
  capturedBareModifier: BareModifierSpec | null;
  holdToTalk: boolean;
  hotkey: string;
  telemetryOptIn: boolean;
  analyticsOptIn: boolean;
  isSavingCompletion: boolean;
  onTelemetryChange: (checked: boolean) => void;
  onAnalyticsChange: (checked: boolean) => void;
  onComplete: () => void | Promise<void>;
  finishError: string | null;
  /** Offered only when the privacy choices are saved. */
  onOpenAnyway?: () => void;
  onReportProblem: () => void;
  /** Set when this device has no active trial or license, so dictation is blocked. */
  licenseBlocked: ReturnType<typeof blockedLicenseStatus>;
  onBuy: () => void;
  /** Finishes setup and opens the License page to enter a key. */
  onHaveKey: () => void;
}) {
  const finishLabel = licenseBlocked ? "Open Voicetypr" : "Start using Voicetypr";
  return (
    <section className="mx-auto flex w-full max-w-xl flex-col items-center gap-6 text-center">
      <div className="flex size-16 items-center justify-center rounded-3xl bg-sage text-sage-foreground shadow-sm">
        <ShieldCheck className="size-8" />
      </div>
      <div className="flex flex-col gap-3">
        <h1 className="text-4xl font-semibold tracking-[-0.04em]">
          {licenseBlocked ? "Setup is done" : "You're all set"}
        </h1>
        {licenseBlocked ? null : (
          <p className="text-muted-foreground">
            Voicetypr is ready to use.{" "}
            {capturedBareModifier ? (
              holdToTalk ? (
                <>
                  Hold {formatBareModifierLabel(capturedBareModifier)} anywhere to start recording;
                  release to stop.
                </>
              ) : (
                <>
                  Tap {formatBareModifierLabel(capturedBareModifier)} anywhere to start or stop
                  recording.
                </>
              )
            ) : !hotkey ? (
              <>Voicetypr couldn't confirm your hotkey. Check it in Settings → Recording.</>
            ) : holdToTalk ? (
              <>Hold {formatHotkey(hotkey)} anywhere to start recording; release to stop.</>
            ) : (
              <>Press {formatHotkey(hotkey)} anywhere to start recording.</>
            )}
          </p>
        )}
      </div>

      {licenseBlocked ? (
        <LicenseRequiredNotice
          status={licenseBlocked}
          disabled={isSavingCompletion}
          onBuy={onBuy}
          onHaveKey={onHaveKey}
        />
      ) : null}

      {licenseBlocked ? null : (
        <p className="w-full rounded-2xl border border-border bg-card p-4 text-left text-sm text-muted-foreground shadow-sm">
          Tip: turn on Polish in Settings to clean up your dictation automatically.
        </p>
      )}

      <div className="flex w-full flex-col gap-3 text-left text-sm">
        <label className="flex items-start gap-3 rounded-2xl border border-border bg-card p-4 shadow-sm">
          <input
            type="checkbox"
            checked={telemetryOptIn}
            disabled={isSavingCompletion}
            onChange={(event) => onTelemetryChange(event.target.checked)}
            className="mt-0.5 size-4 shrink-0 accent-[var(--sage)]"
          />
          <span className="text-muted-foreground">
            <strong className="block font-medium text-foreground">
              Crash &amp; error reporting
            </strong>
            Anonymous crash details go to GlitchTip. No audio, transcripts, clipboard contents, or
            prompts.
          </span>
        </label>

        <label className="flex items-start gap-3 rounded-2xl border border-border bg-card p-4 shadow-sm">
          <input
            type="checkbox"
            checked={analyticsOptIn}
            disabled={isSavingCompletion}
            onChange={(event) => onAnalyticsChange(event.target.checked)}
            className="mt-0.5 size-4 shrink-0 accent-[var(--sage)]"
          />
          <span className="text-muted-foreground">
            <strong className="block font-medium text-foreground">Usage analytics</strong>
            Anonymous feature usage, outcomes, and performance buckets with PostHog. No session
            replay.
          </span>
        </label>
      </div>

      {finishError ? (
        <StepErrorAlert
          title={finishError}
          description={
            onOpenAnyway
              ? `Click ${finishLabel} to try again, or Open Voicetypr anyway to leave without saving setup. Until setup is saved, some things such as choosing a microphone may not work, and setup will show again next time. If this keeps happening, send us a report.`
              : `Click ${finishLabel} to try again. If this keeps happening, send us a report.`
          }
          actions={
            onOpenAnyway ? (
              <Button
                size="sm"
                variant="outline"
                disabled={isSavingCompletion}
                onClick={onOpenAnyway}
              >
                Open Voicetypr anyway
              </Button>
            ) : null
          }
          onReportProblem={onReportProblem}
        />
      ) : null}

      <Button
        size={licenseBlocked ? "default" : "lg"}
        variant={licenseBlocked ? "outline" : "default"}
        disabled={isSavingCompletion}
        onClick={() => void onComplete()}
      >
        {isSavingCompletion ? <Spinner /> : null}
        {finishLabel}
      </Button>
    </section>
  );
}
