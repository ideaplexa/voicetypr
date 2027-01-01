import { QuietButton } from "@/components/onboarding/Frame";
import type { Step } from "@/components/onboarding/onboardingTypes";
import { SETUP_STEPS, SETUP_TOTAL } from "@/components/onboarding/setupSteps";
import { createContext, useContext } from "react";

/**
 * What went wrong, in fixed words only. The report starts with this line, so a
 * raw error, name, key or path can never reach it.
 */
const PROBLEMS = {
  step: "this step didn’t finish",
  "model-download": "the voice model download stopped",
  microphone: "the microphone isn’t working",
  "microphone-permission": "the microphone is off for Voicetypr",
  shortcut: "the shortcut isn’t working",
  "first-try": "the first try didn’t work",
  polish: "Polish didn’t connect",
  "trial-start": "the trial didn’t start",
  "license-check": "the license check failed",
  "license-key": "the license key didn’t work",
  offline: "Voicetypr couldn’t be reached",
} as const;

export type SetupProblem = keyof typeof PROBLEMS;

/** The opening line of a report from a failed setup step; the user writes on below it. */
export function setupReportMessage(step: Step, problem: SetupProblem) {
  const { progress, label } = SETUP_STEPS[step];
  return `Setup step ${progress} of ${SETUP_TOTAL} (${label}): ${PROBLEMS[problem]}.\n\n`;
}

/** Opens the report dialog about a problem; null while it can't open, such as during shortcut capture. */
export const GetHelpContext = createContext<((problem: SetupProblem) => void) | null>(null);

/** Sits next to a setup error. */
export function GetHelpButton({ problem }: { problem: SetupProblem }) {
  const getHelp = useContext(GetHelpContext);
  return getHelp ? (
    <QuietButton className="shrink-0 underline underline-offset-2" onClick={() => getHelp(problem)}>Get help</QuietButton>
  ) : null;
}
