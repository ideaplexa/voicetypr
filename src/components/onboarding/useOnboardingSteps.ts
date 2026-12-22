import { rememberResumeStep, savedResumeStep, walkSteps } from "@/components/onboarding/setupSteps";
import type { Step } from "@/components/onboarding/onboardingTypes";
import { useCallback, useEffect, useState } from "react";

export function useOnboardingSteps({ previewStep }: { previewStep?: Step }) {
  // Setup reopens where the user left it, by Finish later or by quitting.
  const [currentStep, setCurrentStep] = useState<Step>(
    () => previewStep ?? savedResumeStep() ?? "promise",
  );
  const [stepError, setStepError] = useState<string | null>(null);

  const goTo = useCallback((step: Step) => {
    setStepError(null);
    setCurrentStep(step);
  }, []);

  useEffect(() => {
    if (!previewStep) rememberResumeStep(currentStep);
  }, [currentStep, previewStep]);

  const walk = (from: Step, by: 1 | -1) => walkSteps(from, by, () => false);
  const after = (step: Step) => walk(step, 1);
  const before = (step: Step) => walk(step, -1);

  return {
    currentStep,
    stepError,
    setStepError,
    goTo,
    after,
    before,
    advanceAfter: (step: Step) => setCurrentStep(after(step)),
    advanceBefore: (step: Step) => setCurrentStep(before(step)),
    advanceIfCurrent: (step: Step) => {
      setCurrentStep((current) => (current === step ? after(step) : current));
    },
  };
}
