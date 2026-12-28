import { DoneConsent, DoneStep } from "@/components/onboarding/DoneStep";
import { KeyStep } from "@/components/onboarding/KeyStep";
import { CheckFailedStep, TrialEndedStep } from "@/components/onboarding/LicenceStates";
import { TrialFooter, TrialStep } from "@/components/onboarding/TrialStep";
import { openExternalLink } from "@/components/sections/accountLicenseUtils";
import type { LicenseStatus, TrialStartError } from "@/types";
import { useState, type ReactNode } from "react";

export function trialLine(status: LicenseStatus | null | undefined) {
  return status?.status === "licensed"
    ? "Your license is active."
    : status?.status === "trial"
      ? `Your trial has ${status.trial_days_left ?? 7} day${status.trial_days_left === 1 ? "" : "s"} left.`
      : "Your setup is saved.";
}

/** Step 8: trial, license, recovery states and the final ready summary in one step. */
export function LicenseStep({
  licenseStatus,
  licenseCheckFailed,
  pending,
  summary,
  caps,
  holdToTalk,
  saving,
  telemetryChecked,
  telemetryDisabled,
  onTelemetryChange,
  onBuy,
  onStartTrial,
  onActivateLicense,
  onRecheckLicense,
  onFinish,
  onOpenGuide,
  onUnlocked,
  notice,
}: {
  licenseStatus?: LicenseStatus | null;
  licenseCheckFailed?: boolean;
  pending: boolean;
  summary: [string, string][];
  caps: string[];
  holdToTalk: boolean;
  saving: boolean;
  telemetryChecked: boolean;
  telemetryDisabled: boolean;
  onTelemetryChange: (checked: boolean) => void;
  onBuy?: () => void;
  onStartTrial?: (name: string, email: string) => Promise<TrialStartError | null>;
  onActivateLicense?: (key: string) => Promise<string | null>;
  onRecheckLicense?: () => Promise<void>;
  onFinish: () => void;
  onOpenGuide: () => void;
  /** A key or a trial was accepted here, before the license status catches up. */
  onUnlocked?: () => void;
  notice?: ReactNode;
}) {
  const [enteringKey, setEnteringKey] = useState(false);
  const [unreachable, setUnreachable] = useState(false);
  const [unlocked, setUnlocked] = useState<"trial" | "licensed" | null>(null);
  const [rechecking, setRechecking] = useState(false);
  const hasAccess = unlocked !== null || licenseStatus?.status === "licensed" || licenseStatus?.status === "trial";

  const [seenStatus, setSeenStatus] = useState(licenseStatus?.status);
  if (seenStatus !== licenseStatus?.status) {
    setSeenStatus(licenseStatus?.status);
    if (licenseStatus?.status === "licensed" || licenseStatus?.status === "trial") setUnreachable(false);
  }

  const buy = () => {
    if (onBuy) onBuy();
    else void openExternalLink("https://voicetypr.com/#pricing");
  };

  if (licenseCheckFailed && !hasAccess) {
    return (
      <CheckFailedStep
        checking={rechecking}
        onRecheck={() => {
          setRechecking(true);
          void (onRecheckLicense ?? (async () => undefined))().finally(() => setRechecking(false));
        }}
      />
    );
  }

  if (enteringKey && !hasAccess) {
    return (
      <KeyStep
        backLabel={licenseStatus?.status === "expired" ? "Buy a license instead" : "Start a trial instead"}
        onBuy={() => setEnteringKey(false)}
        onActivate={async (key) => {
          const error = await (onActivateLicense?.(key) ?? Promise.resolve("License activation is unavailable"));
          if (error === null) {
              setUnlocked("licensed");
              onUnlocked?.();
            }
          return error;
        }}
      />
    );
  }

  if (licenseStatus?.status === "expired" && !hasAccess) {
    return <TrialEndedStep onBuy={buy} onHaveKey={() => setEnteringKey(true)} />;
  }

  if (hasAccess) {
    const access = unlocked === "licensed" || licenseStatus?.status === "licensed"
      ? "License active"
      : unlocked === "trial"
        ? "7-day trial started"
        : licenseStatus?.status === "trial"
          ? `${licenseStatus.trial_days_left ?? 7} days left in trial`
          : "Ready";
    return (
      <div className="flex flex-col items-center gap-6">
        <DoneStep
          title={!unlocked && licenseStatus?.status === "licensed" ? "Welcome back" : "You’re Ready"}
          line={trialLine(unlocked ? { status: unlocked === "licensed" ? "licensed" : "trial", trial_days_left: 7 } : licenseStatus)}
          caps={caps}
          holdToTalk={holdToTalk}
          saving={saving}
          onFinish={onFinish}
          onSeeCapabilities={onOpenGuide}
          notice={notice}
          summary={[...summary, ["Trial or license", access]]}
        />
        <DoneConsent checked={telemetryChecked} disabled={telemetryDisabled} onChange={onTelemetryChange} />
      </div>
    );
  }

  return (
    <div className="flex flex-col items-center gap-6">
      <TrialStep
        pending={pending}
        unreachable={unreachable}
        onUnreachableChange={setUnreachable}
        onHaveKey={() => setEnteringKey(true)}
        onBuy={buy}
        onStartTrial={async (name, email) => {
          const error = await (onStartTrial?.(name, email) ?? Promise.resolve("trial_failed" as const));
          if (error === null) {
            setUnlocked("trial");
            onUnlocked?.();
          }
          return error;
        }}
      />
      <TrialFooter />
    </div>
  );
}
