import type { OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import { describeSaveError } from "@/components/onboarding/onboardingErrors";
import { useOfflinePreparation } from "@/components/onboarding/useOfflinePreparation";
import { useOnboardingCompletion } from "@/components/onboarding/useOnboardingCompletion";
import { useOnboardingPermissions } from "@/components/onboarding/useOnboardingPermissions";
import { useOnboardingPlace } from "@/components/onboarding/useOnboardingPlace";
import { useOnboardingShortcut } from "@/components/onboarding/useOnboardingShortcut";
import { useOnboardingSteps } from "@/components/onboarding/useOnboardingSteps";
import type { StartingPolishStyle } from "@/components/onboarding/UseStep";
import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { isMacOS } from "@/lib/platform";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";

const log = createLogger("onboarding");
export function useOnboardingDesktop({
  onCompletionStart,
  onCompletionError,
  onComplete,
  onOpenAnyway,
  modelManagement,
  previewStep,
  licenseStatus,
}: OnboardingDesktopProps) {
  const needsTrial = licenseStatus?.status !== "licensed" && licenseStatus?.status !== "trial";
  const { updateSettings } = useSettings();
  const preparation = useOfflinePreparation(modelManagement);
  const steps = useOnboardingSteps({ previewStep, needsTrial });
  const completion = useOnboardingCompletion({
    onCompletionStart,
    onCompletionError,
    onComplete,
    onOpenAnyway,
    setStepError: steps.setStepError,
  });
  const permissionFlow = useOnboardingPermissions(steps.currentStep);
  const place = useOnboardingPlace({
    modelManagement,
    preparation,
    setStepError: steps.setStepError,
  });
  const shortcut = useOnboardingShortcut({
    setStepError: steps.setStepError,
    advanceFromShortcut: () => steps.advanceIfCurrent("shortcut"),
  });
  const [isReportOpen, setIsReportOpen] = useState(false);
  const { currentStep } = steps;
  const { models } = modelManagement;
  const placeFlow = place.flow;

  const prepareLocal = async () => {
    if (!preparation.recommended) return false;
    // The route was ended when This Mac was continued; starting a model never ends a route by itself.
    await preparation.prepare(preparation.recommended);
    return true;
  };

  // One automatic start per model, so a cancelled download stays cancelled
  // while a model chosen for another language still starts.
  const preparingStarted = useRef<string | null>(null);
  const startPreparing = () => {
    const target = preparation.recommended;
    if (
      !target ||
      preparingStarted.current === target ||
      placeFlow.sourceReady ||
      models[target]?.downloaded
    )
      return;
    preparingStarted.current = target;
    void prepareLocal().catch(() => {
      preparingStarted.current = null;
    });
  };

  const startPreparingRef = useRef(startPreparing);
  useEffect(() => {
    startPreparingRef.current = startPreparing;
  });
  // The on-device engine starts downloading on the model step, where its progress shows.
  useEffect(() => {
    if (currentStep === "engine" && placeFlow.sourceType === "local" && place.sourceRestored)
      startPreparingRef.current();
  }, [currentStep, placeFlow.sourceType, place.sourceRestored, preparation.recommended]);

  /**
   * `applyNow`: Polish can run here, so the pick becomes the style of the very next dictation.
   * `keepForOwnProvider`: also keep it as the style a provider of the user's own starts in.
   */
  const chooseStartingStyle = async (
    style: StartingPolishStyle | null,
    { applyNow, keepForOwnProvider }: { applyNow: boolean; keepForOwnProvider: boolean },
  ) => {
    if (style && applyNow)
      await invoke("update_enhancement_options", { options: { preset: style } });
    // No pick keeps whatever is saved, so passing through again never erases an earlier pick.
    if (style && (!applyNow || keepForOwnProvider))
      await updateSettings({ starting_polish_style: style });
    steps.advanceAfter("use");
  };

  const handleNext = async () => {
    try {
      if (currentStep === "engine") {
        if (preparation.savingLanguage) return;
        try {
          if (placeFlow.sourceType === "local" && !placeFlow.sourceReady) {
            if (models[preparation.recommended ?? ""]?.downloaded) await prepareLocal();
            else startPreparing();
          }
          await place.leaveSource();
        } catch (error) {
          log.error(`Leaving the engine step failed (${describeSaveError(error).kind})`);
          steps.setStepError("Voicetypr couldn’t set up where dictation runs.");
          return;
        }
        steps.setStepError(null);
        steps.advanceAfter("engine");
        return;
      }

      if (currentStep === "shortcut") {
        if (!(await shortcut.saveShortcut())) return;
        steps.advanceAfter("shortcut");
        return;
      }

      if (currentStep === "source" && !(await place.continueSource())) return;
      if (currentStep === "language" && preparation.savingLanguage) return;
      steps.advanceAfter(currentStep);
    } catch (error) {
      log.error("Failed to advance onboarding:", error);
      toast.error(error instanceof Error ? error.message : "Failed to continue onboarding");
    }
  };

  const handleBack = async () => {
    if (place.hasPendingRemoteNow()) return;
    // Back only moves: a place picked on Where applies on Continue, never on the way back.
    if (currentStep === "source") {
      await placeFlow.restorePlace();
      steps.advanceBefore("source");
      return;
    }
    // A key save or peer selection still on its way from Engine no longer applies.
    if (currentStep === "engine") place.dropPicks();
    if (currentStep === "use") steps.leaveUse();
    steps.setStepError(null);
    steps.advanceBefore(currentStep);
  };

  const canProceed = () => {
    switch (currentStep) {
      case "language":
      case "engine":
        return !preparation.savingLanguage;
      case "permissions":
        return !isMacOS || permissionFlow.permissions.microphone.status === "granted";
      case "shortcut":
        return !shortcut.isEditingHotkey;
      default:
        return true;
    }
  };

  const nextDisabled = placeFlow.selectingRemote || !canProceed();

  return {
    currentStep,
    chooseStartingStyle,
    goTo: steps.goTo,
    ...placeFlow,
    preparation,
    after: steps.after,
    leaveFork: steps.leaveFork,
    chooseTrial: steps.chooseTrial,
    handleBack,
    handleNext,
    nextDisabled,
    ...permissionFlow,
    ...shortcut,
    // Hidden while the shortcut editor captures keys, so Report a problem never
    // opens behind an editor that swallows typing.
    stepError: shortcut.isEditingHotkey ? null : steps.stepError,
    /** Names why the step on screen failed; its notice offers the way on. */
    failStep: steps.setStepError,
    isReportOpen,
    onReportOpenChange: setIsReportOpen,
    ...completion,
  };
}
