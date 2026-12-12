import type { ScreenId } from "@/components/navigation";
import type { OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import { describeSaveError } from "@/components/onboarding/onboardingErrors";
import { forgetResumeStep } from "@/components/onboarding/setupSteps";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

const log = createLogger("onboarding");

type CompletionProps = Pick<
  OnboardingDesktopProps,
  "onCompletionStart" | "onCompletionError" | "onComplete" | "onOpenAnyway"
>;

export function useOnboardingCompletion({
  onCompletionStart,
  onCompletionError,
  onComplete,
  onOpenAnyway,
  setStepError,
}: CompletionProps & { setStepError: (message: string | null) => void }) {
  const { settings, refreshSettings, updateSettings } = useSettings();
  // Sharing is opt-in: the box starts unticked unless the user already chose.
  const [telemetryOptIn, setTelemetryOptIn] = useState(false);
  // Asked once: only when no sharing choice is stored; unknown after a failed read.
  const [consentRequired, setConsentRequired] = useState<boolean | null>(null);
  const [isSavingCompletion, setIsSavingCompletion] = useState(false);
  const [canOpenAnyway, setCanOpenAnyway] = useState(false);

  // A relaunched onboarding keeps a choice the user already made.
  useEffect(() => {
    let cancelled = false;
    invoke<{ enabled: boolean; consent_required?: boolean } | null>("get_telemetry_status")
      .then((telemetry) => {
        if (cancelled) return;
        const answered = telemetry?.consent_required === false;
        setConsentRequired(!answered);
        if (answered) setTelemetryOptIn(telemetry.enabled);
      })
      .catch((error) => {
        log.error("Failed to read stored privacy choices:", error);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const savePrivacyChoice = async () => {
    if (consentRequired) await invoke("set_telemetry_consent", { enabled: telemetryOptIn });
  };

  // Saves the privacy choice as it is now before leaving, so a box changed
  // after the failed finish is never lost.
  const openAnyway = async () => {
    setIsSavingCompletion(true);
    try {
      await savePrivacyChoice();
    } catch (error) {
      log.error(`Saving the privacy choice failed (${describeSaveError(error).kind})`);
      setCanOpenAnyway(false);
      setStepError("Voicetypr couldn’t save your privacy choice.");
      return;
    } finally {
      setIsSavingCompletion(false);
    }
    onOpenAnyway?.();
  };

  const saveCompletion = async () => {
    if (!settings) {
      void refreshSettings();
      throw new Error("Settings unavailable");
    }
    await updateSettings({ onboarding_completed: true }, { publishAfterSave: true });
  };

  const completeOnboarding = async (open?: ScreenId) => {
    setIsSavingCompletion(true);
    onCompletionStart?.(open);
    let privacySaved = false;
    try {
      // Persist privacy choices before publishing onboarding completion. The
      // settings context updates optimistically, so setting onboarding_completed
      // first would mount the main app's consent dialog while these writes were
      // still pending. That dialog would then retain the old default-on state.
      await savePrivacyChoice();
      privacySaved = true;
      await saveCompletion();
      forgetResumeStep();
      onComplete(open);

      try {
        await invoke("record_onboarding_completed");
      } catch (analyticsError) {
        // Capturing the acknowledgement event is best-effort. The consent
        // choices themselves have already been persisted successfully.
        log.error("Failed to record onboarding completion:", analyticsError);
      }
    } catch (error) {
      onCompletionError?.();
      log.error(`Failed to complete onboarding (${describeSaveError(error).kind})`);
      // Leaving setup is offered only once the privacy choice is saved, so an
      // opt-out is never lost on the way into the app.
      setCanOpenAnyway(privacySaved);
      setStepError(
        privacySaved
          ? "Voicetypr couldn’t save that setup is finished."
          : "Voicetypr couldn’t save your privacy choice.",
      );
    } finally {
      setIsSavingCompletion(false);
    }
  };

  return {
    telemetryOptIn,
    consentRequired,
    isSavingCompletion,
    onTelemetryChange: setTelemetryOptIn,
    saveCompletion,
    completeOnboarding,
    onOpenAnyway: canOpenAnyway && onOpenAnyway ? () => void openAnyway() : undefined,
  };
}
