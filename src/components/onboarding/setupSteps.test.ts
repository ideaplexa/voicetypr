import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  SETUP_STEPS,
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
  it("lets the user skip every step whose own buttons don't already move on", () => {
    const own = ["promise", "result", "fork", "buy", "trial", "done"];
    for (const step of STEP_ORDER) expect(SETUP_STEPS[step].skip !== undefined, step).toBe(!own.includes(step));
  });

  it("never reopens on a step that needs answers only the left session held", () => {
    for (const step of STEP_ORDER) {
      expect(["language", "engine", "result", "use", "tour", "trial"]).not.toContain(SETUP_STEPS[step].resume);
    }
  });

  it("passes over steps that no longer apply, in order", () => {
    expect(walkSteps("try", 1, () => false)).toBe("result");
    expect(walkSteps("fork", 1, (step) => step === "use" || step === "tour")).toBe("buy");
    expect(walkSteps("buy", -1, (step) => step === "use" || step === "tour")).toBe("fork");
    expect(walkSteps("done", 1, () => false)).toBe("done");
  });
});

describe("where setup reopens", () => {
  it("remembers the step to reopen on and forgets it once setup is finished", () => {
    rememberResumeStep("trial");
    expect(savedResumeStep()).toBe("buy");
    rememberResumeStep("engine");
    expect(savedResumeStep()).toBe("source");
    rememberResumeStep("done");
    expect(savedResumeStep()).toBe("buy");
    rememberResumeStep("try");
    expect(savedResumeStep()).toBe("polish");
    localStorage.setItem("setup_resume_step", "result");
    expect(savedResumeStep()).toBe("polish");
    forgetResumeStep();
    expect(savedResumeStep()).toBeNull();
  });

  it("counts as left for later only after Finish later, not after a quit", () => {
    rememberResumeStep("shortcut");
    expect(setupLeftForLater()).toBeNull();
    leaveSetupForLater("shortcut");
    expect(setupLeftForLater()).toBe("shortcut");
    forgetResumeStep();
    expect(setupLeftForLater()).toBeNull();
  });

  it("reopens at Buy for a user who closed setup there before this version, unless a newer step is saved", () => {
    localStorage.setItem("onboarding_reached_buy", "true");
    expect(savedResumeStep()).toBe("buy");
    expect(localStorage.getItem("onboarding_reached_buy")).toBeNull();
    localStorage.setItem("onboarding_reached_buy", "true");
    rememberResumeStep("polish");
    expect(savedResumeStep()).toBe("polish");
  });

  it("ignores anything it doesn't know as a step", () => {
    localStorage.setItem("setup_resume_step", "toString");
    expect(savedResumeStep()).toBeNull();
  });
});
