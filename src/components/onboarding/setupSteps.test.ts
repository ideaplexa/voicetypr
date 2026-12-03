import { beforeEach, describe, expect, it } from "vitest";
import { SETUP_STEPS, STEP_ORDER, forgetResumeStep, rememberResumeStep, savedResumeStep, walkSteps } from "./setupSteps";

beforeEach(() => localStorage.clear());

describe("the setup step model", () => {
  it("lets the user leave every step but Done, and skip every step whose own buttons don't already move on", () => {
    const own = ["promise", "result", "fork", "buy", "trial", "done"];
    for (const step of STEP_ORDER) {
      expect(SETUP_STEPS[step].resume !== undefined, step).toBe(step !== "done");
      expect(SETUP_STEPS[step].skip !== undefined, step).toBe(!own.includes(step));
    }
  });

  it("never reopens on a step that needs this session's answers", () => {
    for (const step of STEP_ORDER) {
      expect(["result", "use", "tour", "trial", "done"]).not.toContain(SETUP_STEPS[step].resume);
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
    rememberResumeStep("done");
    expect(savedResumeStep()).toBe("buy");
    forgetResumeStep();
    expect(savedResumeStep()).toBeNull();
  });

  it("reopens at Buy for a user who closed setup there before this version", () => {
    localStorage.setItem("onboarding_reached_buy", "true");
    expect(savedResumeStep()).toBe("buy");
    expect(localStorage.getItem("onboarding_reached_buy")).toBeNull();
  });

  it("ignores anything it doesn't know as a step", () => {
    localStorage.setItem("setup_resume_step", "toString");
    expect(savedResumeStep()).toBeNull();
  });
});
