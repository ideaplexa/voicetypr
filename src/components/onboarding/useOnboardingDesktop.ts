import type { OnboardingDesktopProps } from "@/components/onboarding/onboardingTypes";
import { describeSaveError } from "@/components/onboarding/onboardingErrors";
import { useOfflinePreparation } from "@/components/onboarding/useOfflinePreparation";
import { useOnboardingCompletion } from "@/components/onboarding/useOnboardingCompletion";
import { useOnboardingPermissions } from "@/components/onboarding/useOnboardingPermissions";
import { useOnboardingPlace } from "@/components/onboarding/useOnboardingPlace";
import { useOnboardingShortcut } from "@/components/onboarding/useOnboardingShortcut";
import { useOnboardingSteps } from "@/components/onboarding/useOnboardingSteps";
import { createLogger } from "@/lib/logger";
import { useState } from "react";
import { toast } from "sonner";

const log = createLogger("onboarding");

export function useOnboardingDesktop({
  onCompletionStart,
  onCompletionError,
  onComplete,
  onOpenAnyway,
  modelManagement,
  previewStep,
}: OnboardingDesktopProps) {
  const preparation = useOfflinePreparation(modelManagement);
  const steps = useOnboardingSteps({ previewStep });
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

  // A model downloads only once the user asks for it: Continue on voice setup, or its Download button.
  // The route was ended when This Mac was continued; starting a model never ends a route by itself.
  const prepareLocal = async () => {
    const name = preparation.name;
    if (!name || preparation.ready) return;
    const preparing = preparation.prepare(name);
    // A download goes on behind the next steps, and its failure shows where it is waited for.
    if (models[name]?.downloaded) await preparing;
    else void preparing.catch(() => log.error("Starting the voice model download failed"));
  };

  const handleNext = async () => {
    try {
      if (currentStep === "source") {
        if (!(await place.continueSource())) return;
        steps.advanceAfter("source");
        return;
      }

      if (currentStep === "engine") {
        if (preparation.savingLanguage) return;
        try {
          if (placeFlow.sourceType === "local") await prepareLocal();
          await place.leaveSource();
        } catch (error) {
          log.error(`Leaving the voice setup step failed (${describeSaveError(error).kind})`);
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

      steps.advanceAfter(currentStep);
    } catch (error) {
      log.error("Failed to advance onboarding:", error);
      toast.error(error instanceof Error ? error.message : "Failed to continue onboarding");
    }
  };

  const handleBack = async () => {
    if (place.hasPendingRemoteNow()) return;
    // Back only moves: a place picked on the source step applies on Continue, never on the way back.
    if (currentStep === "source") {
      await placeFlow.restorePlace();
      steps.advanceBefore("source");
      return;
    }
    // A key save or peer selection still on its way from voice setup no longer applies.
    if (currentStep === "engine") place.dropPicks();
    steps.setStepError(null);
    steps.advanceBefore(currentStep);
  };

  const canProceed = () => {
    switch (currentStep) {
      case "engine":
        return !preparation.savingLanguage;
      case "permissions":
        return permissionFlow.permissions.microphone.status === "granted";
      case "shortcut":
        return !shortcut.isEditingHotkey;
      default:
        return true;
    }
  };

  const nextDisabled = placeFlow.selectingRemote || !canProceed();

  return {
    currentStep,
    goTo: steps.goTo,
    ...placeFlow,
    preparation,
    after: steps.after,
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
