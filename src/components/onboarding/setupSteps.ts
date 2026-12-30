import type { Step } from "@/components/onboarding/onboardingTypes";

/**
 * What "Skip for now" leaves in place on a step. Every default is safe: the
 * app opens, and dictation works or Home says what is still missing.
 * - `in-force`: dictation keeps running where it runs now and nothing is written; a place or
 *   pick never continued is dropped (the rules are in `placeExits.ts`).
 * - `keep`: the step's choice stays as it is on screen (language, Polish).
 * - `ask-later`: nothing is asked now; Home shows what is still off.
 * - `default-shortcut`: the default shortcut is saved.
 * - `pass`: the step is passed over (no first try).
 */
export type SkipDefault = "in-force" | "keep" | "ask-later" | "default-shortcut" | "pass";

export interface StepSpec {
  /** "Step N of 8" on the progress bar. */
  progress: number;
  /** Skip for now and the default it applies; absent where the step's own buttons are the way on. */
  skip?: SkipDefault;
  /** Where setup reopens after Finish later or a quit. */
  resume: Step;
  /** What is left, for Home's row: "Pick up where you left off: …". */
  label: string;
}

/** The eight steps the user sees. Trial, license and ready are states of `buy`, not extra steps. */
export const STEP_ORDER: readonly Step[] = [
  "promise",
  "permissions",
  "source",
  "engine",
  "shortcut",
  "try",
  "polish",
  "buy",
];

export const SETUP_STEPS: Readonly<Record<Step, StepSpec>> = {
  promise: { progress: 1, resume: "promise", label: "getting started" },
  permissions: { progress: 2, skip: "ask-later", resume: "permissions", label: "permissions and your microphone" },
  source: { progress: 3, skip: "in-force", resume: "source", label: "choosing your voice engine" },
  engine: { progress: 4, skip: "in-force", resume: "engine", label: "setting up your voice" },
  shortcut: { progress: 5, skip: "default-shortcut", resume: "shortcut", label: "your shortcut" },
  try: { progress: 6, skip: "pass", resume: "try", label: "your first try" },
  polish: { progress: 7, skip: "keep", resume: "polish", label: "Polish" },
  buy: { progress: 8, resume: "buy", label: "your trial or license" },
};

export const SETUP_TOTAL = 8;

/** The nearest step from `from` in direction `by` that `passedOver` keeps; `from` when there is none. */
export function walkSteps(from: Step, by: 1 | -1, passedOver: (step: Step) => boolean): Step {
  for (let i = STEP_ORDER.indexOf(from) + by; i >= 0 && i < STEP_ORDER.length; i += by) {
    if (!passedOver(STEP_ORDER[i])) return STEP_ORDER[i];
  }
  return from;
}

const RESUME_KEY = "setup_resume_step";
/** Set only by Finish later: the user chose to leave, so the app opens and Home offers to continue. */
const LEFT_KEY = "setup_left_for_later";
/** Which step order the saved step belongs to; absent for the order that had Polish before the first try. */
const ORDER_KEY = "setup_step_order";
const ORDER = "try-first";
/** Before this, setup remembered only that it reached Buy. */
const LEGACY_REACHED_BUY = "onboarding_reached_buy";

/**
 * Step ids saved by onboarding before the eight-step flow. Each one lands on
 * the new step that asks for the same thing, or the next real decision when
 * the old screen was removed.
 */
const LEGACY_STEPS: Record<string, Step> = {
  language: "engine",
  result: "try",
  fork: "buy",
  use: "buy",
  tour: "buy",
  trial: "buy",
  done: "buy",
};

const stepFor = (value: string | null): Step | null => {
  if (!value) return null;
  if ((STEP_ORDER as readonly string[]).includes(value)) return value as Step;
  return Object.prototype.hasOwnProperty.call(LEGACY_STEPS, value) ? LEGACY_STEPS[value] : null;
};

/** The step setup reopens on, or null when there is nothing to pick up. */
export function savedResumeStep(): Step | null {
  try {
    const saved = stepFor(localStorage.getItem(RESUME_KEY));
    // Whoever stopped on Polish while it came first has not had a first try yet, so that is what is next.
    if (saved === "polish" && localStorage.getItem(ORDER_KEY) !== ORDER) return "try";
    if (saved) return SETUP_STEPS[saved].resume;
    if (localStorage.getItem(LEGACY_REACHED_BUY)) {
      localStorage.removeItem(LEGACY_REACHED_BUY);
      localStorage.setItem(RESUME_KEY, "buy");
      return "buy";
    }
    return null;
  } catch {
    return null;
  }
}

/** Remembers where setup reopens if the user leaves from `step`. */
export function rememberResumeStep(step: Step) {
  try {
    localStorage.setItem(RESUME_KEY, SETUP_STEPS[step].resume);
    localStorage.setItem(ORDER_KEY, ORDER);
  } catch {
    // Storage blocked: setup starts from the welcome next time.
  }
}

/** Finish later: remembers the step and that the user chose to leave. */
export function leaveSetupForLater(step: Step) {
  rememberResumeStep(step);
  try {
    localStorage.setItem(LEFT_KEY, "1");
  } catch {
    // Storage blocked: Home has no row to continue, setup still opens from Settings → Reset.
  }
}

/** The step to continue on when the user left setup with Finish later; null otherwise. */
export function setupLeftForLater(): Step | null {
  try {
    return localStorage.getItem(LEFT_KEY) ? savedResumeStep() : null;
  } catch {
    return null;
  }
}

const reopening = new EventTarget();

/** Home's Continue setup: the app shows setup again, even when this session opened without finishing it. */
export function continueSetup() {
  reopening.dispatchEvent(new Event("continue"));
}

/** Calls `show` whenever Continue setup is asked for; returns the unsubscribe. */
export function onContinueSetup(show: () => void) {
  reopening.addEventListener("continue", show);
  return () => reopening.removeEventListener("continue", show);
}

/** Setup is finished or reset: it starts from the welcome next time. */
export function forgetResumeStep() {
  try {
    localStorage.removeItem(RESUME_KEY);
    localStorage.removeItem(LEFT_KEY);
    localStorage.removeItem(ORDER_KEY);
    localStorage.removeItem(LEGACY_REACHED_BUY);
  } catch {
    // Nothing stored.
  }
}
