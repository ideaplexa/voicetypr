import { rememberResumeStep, savedResumeStep, walkSteps } from "@/components/onboarding/setupSteps";
import type { Step } from "@/components/onboarding/onboardingTypes";
import { useCallback, useEffect, useState } from "react";

export function useOnboardingSteps({
  previewStep,
  needsTrial,
}: {
  previewStep?: Step;
  needsTrial: boolean;
}) {
  // Setup reopens where the user left it, by Finish later or by quitting.
  const [currentStep, setCurrentStep] = useState<Step>(
    () => previewStep ?? savedResumeStep() ?? "promise",
  );
  const [stepError, setStepError] = useState<string | null>(null);
  const [wantsTrial, setWantsTrial] = useState(false);
  const [wantsTour, setWantsTour] = useState(false);
  const [wantsUse, setWantsUse] = useState(false);

  const goTo = useCallback((step: Step) => {
    setStepError(null);
    setCurrentStep(step);
  }, []);

  useEffect(() => {
    if (!previewStep) rememberResumeStep(currentStep);
  }, [currentStep, previewStep]);

  // A step that no longer applies is passed over: Buy and the trial page with
  // access, the trial page before "Start 7-day trial", and the deeper path
  // unless the fork chose it.
  const paid = (step: Step) => step === "buy" || step === "trial";
  const passedOver = (step: Step) =>
    (paid(step) && !needsTrial) ||
    (step === "trial" && !wantsTrial) ||
    (step === "tour" && !wantsTour) ||
    (step === "use" && !wantsUse);
  const walk = (from: Step, by: 1 | -1) => walkSteps(from, by, passedOver);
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
    /** The fork after the result: the deeper path (10a first when Polish is on, then the tour), or straight on. */
    leaveFork: (deeper: boolean, withStyle: boolean) => {
      setWantsTour(deeper);
      setWantsUse(deeper && withStyle);
      setCurrentStep(!deeper ? walk("tour", 1) : withStyle ? "use" : "tour");
    },
    /** From Buy: the name and email page that starts the trial. */
    chooseTrial: () => {
      setWantsTrial(true);
      setCurrentStep("trial");
    },
    leaveUse: () => setWantsUse(false),
  };
}
