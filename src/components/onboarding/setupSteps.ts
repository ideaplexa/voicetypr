import type { Step } from "@/components/onboarding/onboardingTypes";

/**
 * What "Skip for now" leaves in place on a step. Every default is safe: the
 * app opens, and dictation works or Home says what is still missing.
 * - `keep`: the step's choice stays as it is on screen (language, Polish).
 * - `this-computer`: dictation runs on this computer.
 * - `no-engine`: no engine is chosen; a model already downloading keeps going.
 * - `ask-later`: nothing is asked now; Home shows what is still off.
 * - `default-shortcut`: the default shortcut is saved.
 * - `pass`: the step is passed over (no first try, no starting style, no tour).
 */
export type SkipDefault = "keep" | "this-computer" | "no-engine" | "ask-later" | "default-shortcut" | "pass";

export interface StepSpec {
  /** "N of 13" on the progress bar; absent on screens outside the count. */
  progress?: number;
  /** Skip for now and the default it applies; absent where the step's own buttons are the way on. */
  skip?: SkipDefault;
  /** Where Skip for now lands when that is not simply the next step. */
  skipTo?: Step;
  /**
   * Where setup reopens after Finish later or a quit. A step that needs an
   * answer from this session (the first try's words, the fork's choice)
   * reopens on the step that asks for it. Absent where Finish later is not offered.
   */
  resume?: Step;
  /** What is left, for Home's row: "Pick up where you left off: …". */
  label: string;
}

/**
 * Every setup step and how it lets the user go on. A failed step names why in
 * its notice; the notice's one button is the recovery when that is not already
 * on the screen (use the default shortcut, retry a download, open anyway), and
 * otherwise "Skip this step", which applies the same default as Skip for now.
 */
export const SETUP_STEPS: Readonly<Record<Step, StepSpec>> = {
  promise: { resume: "promise", label: "getting started" },
  source: { progress: 1, skip: "this-computer", resume: "source", label: "where dictation runs" },
  language: { progress: 2, skip: "keep", resume: "language", label: "your language" },
  engine: { progress: 3, skip: "no-engine", resume: "engine", label: "choosing a model" },
  permissions: { progress: 4, skip: "ask-later", resume: "permissions", label: "permissions" },
  shortcut: { progress: 5, skip: "default-shortcut", resume: "shortcut", label: "your shortcut" },
  polish: { progress: 6, skip: "keep", resume: "polish", label: "Polish" },
  try: { progress: 7, skip: "pass", skipTo: "fork", resume: "try", label: "your first try" },
  result: { progress: 8, resume: "try", label: "your first try" },
  fork: { progress: 9, resume: "fork", label: "going deeper" },
  use: { progress: 9, skip: "pass", resume: "fork", label: "your Polish style" },
  tour: { progress: 9, skip: "pass", resume: "fork", label: "the tour" },
  buy: { progress: 10, resume: "buy", label: "starting your trial" },
  trial: { progress: 11, resume: "buy", label: "starting your trial" },
  done: { progress: 12, label: "finishing setup" },
};

export const SETUP_TOTAL = 13;

/** The essentials, Polish, the first try and its result, the fork, then Buy, the trial page and Done. */
export const STEP_ORDER: readonly Step[] = [
  "promise",
  "source",
  "language",
  "engine",
  "permissions",
  "shortcut",
  "polish",
  "try",
  "result",
  "fork",
  "use",
  "tour",
  "buy",
  "trial",
  "done",
];

/** The nearest step from `from` in direction `by` that `passedOver` keeps; `from` when there is none. */
export function walkSteps(from: Step, by: 1 | -1, passedOver: (step: Step) => boolean): Step {
  for (let i = STEP_ORDER.indexOf(from) + by; i >= 0 && i < STEP_ORDER.length; i += by) {
    if (!passedOver(STEP_ORDER[i])) return STEP_ORDER[i];
  }
  return from;
}

const RESUME_KEY = "setup_resume_step";
/** Before this, setup remembered only that it reached Buy. */
const LEGACY_REACHED_BUY = "onboarding_reached_buy";

const isStep = (value: string | null): value is Step => value !== null && (STEP_ORDER as readonly string[]).includes(value);

/** The step setup reopens on, or null when there is nothing to pick up. */
export function savedResumeStep(): Step | null {
  try {
    if (localStorage.getItem(LEGACY_REACHED_BUY)) {
      localStorage.removeItem(LEGACY_REACHED_BUY);
      localStorage.setItem(RESUME_KEY, "buy");
    }
    const saved = localStorage.getItem(RESUME_KEY);
    return isStep(saved) ? saved : null;
  } catch {
    return null;
  }
}

/** Remembers where setup reopens if the user leaves from `step`. */
export function rememberResumeStep(step: Step) {
  const resume = SETUP_STEPS[step].resume;
  if (!resume) return;
  try {
    localStorage.setItem(RESUME_KEY, resume);
  } catch {
    // Storage blocked: setup starts from the welcome next time.
  }
}

/** Setup is finished or reset: it starts from the welcome next time. */
export function forgetResumeStep() {
  try {
    localStorage.removeItem(RESUME_KEY);
    localStorage.removeItem(LEGACY_REACHED_BUY);
  } catch {
    // Nothing stored.
  }
}
