import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  SETUP_STEPS,
  SETUP_TOTAL,
  STEP_ORDER,
  continueSetup,
  onContinueSetup,
  forgetResumeStep,
  leaveSetupForLater,
  rememberResumeStep,
  savedResumeStep,
  setupLeftForLater,
  walkSteps,
} from "./setupSteps";

beforeEach(() => localStorage.clear());

describe("Continue setup", () => {
  it("reaches the app shell until it unsubscribes", () => {
    const show = vi.fn();
    const stop = onContinueSetup(show);
    continueSetup();
    stop();
    continueSetup();
    expect(show).toHaveBeenCalledTimes(1);
  });
});

describe("the setup step model", () => {
  it("is the real eight-step sequence", () => {
    expect(STEP_ORDER).toEqual([
      "promise",
      "permissions",
      "source",
      "engine",
      "shortcut",
      "try",
      "polish",
      "buy",
    ]);
    expect(SETUP_TOTAL).toBe(8);
    expect(STEP_ORDER.map((step) => SETUP_STEPS[step].progress)).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
  });

  it("lets the user skip only the steps whose own buttons do not already decide access", () => {
    for (const step of STEP_ORDER) {
      expect(SETUP_STEPS[step].skip !== undefined, step).toBe(step !== "promise" && step !== "buy");
    }
  });

  it("walks backward and forward through the eight steps", () => {
    expect(walkSteps("promise", 1, () => false)).toBe("permissions");
    expect(walkSteps("try", 1, () => false)).toBe("polish");
    expect(walkSteps("buy", -1, () => false)).toBe("polish");
    expect(walkSteps("buy", 1, () => false)).toBe("buy");
  });
});

describe("where setup reopens", () => {
  it("remembers the step to reopen on and forgets it once setup is finished", () => {
    rememberResumeStep("engine");
    expect(savedResumeStep()).toBe("engine");
    rememberResumeStep("try");
    expect(savedResumeStep()).toBe("try");
    forgetResumeStep();
    expect(savedResumeStep()).toBeNull();
  });

  it("maps every legacy saved step to the closest new step", () => {
    const expected: Record<string, string> = {
      language: "engine",
      result: "try",
      fork: "buy",
      use: "buy",
      tour: "buy",
      trial: "buy",
      done: "buy",
    };
    for (const [legacy, step] of Object.entries(expected)) {
      localStorage.setItem("setup_resume_step", legacy);
      expect(savedResumeStep(), legacy).toBe(step);
    }
  });

  it("counts as left for later only after Finish later, not after a quit", () => {
    rememberResumeStep("shortcut");
    expect(setupLeftForLater()).toBeNull();
    leaveSetupForLater("shortcut");
    expect(setupLeftForLater()).toBe("shortcut");
    forgetResumeStep();
    expect(setupLeftForLater()).toBeNull();
  });

  it("reopens at the final step for a user who closed setup there before this version", () => {
    localStorage.setItem("onboarding_reached_buy", "true");
    expect(savedResumeStep()).toBe("buy");
    expect(localStorage.getItem("onboarding_reached_buy")).toBeNull();
    localStorage.setItem("onboarding_reached_buy", "true");
    rememberResumeStep("polish");
    expect(savedResumeStep()).toBe("polish");
  });

  it("gives a first try to whoever stopped on Polish when it still came first", () => {
    localStorage.setItem("setup_resume_step", "polish");
    localStorage.setItem("setup_left_for_later", "1");
    expect(savedResumeStep()).toBe("try");
    expect(setupLeftForLater()).toBe("try");
    // Reaching Polish in the new order is remembered as Polish.
    rememberResumeStep("polish");
    expect(savedResumeStep()).toBe("polish");
    localStorage.clear();
    localStorage.setItem("setup_resume_step", "try");
    expect(savedResumeStep()).toBe("try");
  });

  it("ignores anything it doesn't know as a step", () => {
    localStorage.setItem("setup_resume_step", "toString");
    expect(savedResumeStep()).toBeNull();
  });
});
